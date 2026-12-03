//! Lô ghi đồng bộ (`POST /api/v1/kernel/sync/batch`) hết giờ giữa chừng: lệnh đang chạy bị cắt BÊN TRONG lớp
//! idempotency nên kết quả "không rõ" được lưu và gửi lại cùng key không chạy lần hai; lệnh chưa bắt đầu thì không
//! chạy, gửi lại thì chạy đúng một lần. Chạy trên cả SQLite và Postgres.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::idempotency::{Begin, IdempotencyStore, StoredResponse};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::response::Data;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::sync::SyncResource;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

const LOT_WRITE: Permission = Permission::new("lot.write", "Write lots.");

/// Số lần lệnh chậm và lệnh nhanh bắt đầu chạy.
static SLOW_RUNS: AtomicUsize = AtomicUsize::new(0);
static FAST_RUNS: AtomicUsize = AtomicUsize::new(0);

/// Do something slow.
#[autoxide_kernel::http::endpoint(post, path = "/items/slow", permission = "lot.write",
    responses((status = 200, description = "Done.", body = Data<bool>)))]
async fn run_slow(principal: Principal) -> Result<Data<bool>, Error> {
    principal.require(&LOT_WRITE)?;
    SLOW_RUNS.fetch_add(1, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
    Ok(Data { data: true })
}

/// Do something fast.
#[autoxide_kernel::http::endpoint(post, path = "/items/fast", permission = "lot.write",
    responses((status = 200, description = "Done.", body = Data<bool>)))]
async fn run_fast(principal: Principal) -> Result<Data<bool>, Error> {
    principal.require(&LOT_WRITE)?;
    FAST_RUNS.fetch_add(1, Ordering::SeqCst);
    Ok(Data { data: true })
}

struct Lot;

impl Module for Lot {
    fn manifest(&self) -> Manifest {
        Manifest::new("lot", "").permissions([LOT_WRITE]).unstable(|unstable| {
            unstable.sync_resources([SyncResource::new("items", "/items", LOT_WRITE, "Items.")])
        })
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(autoxide_kernel::routes![run_slow, run_fast])?;
        Ok(())
    }
}

/// Nơi lưu idempotency key trong bộ nhớ, cùng giao kèo với module `idempotency`.
#[derive(Default)]
struct MemoryStore(Mutex<HashMap<String, (Uuid, Option<StoredResponse>)>>);

#[autoxide_kernel::async_trait]
impl IdempotencyStore for MemoryStore {
    async fn begin(
        &self,
        _: &TenantContext,
        scope: &str,
        key: &str,
        _: &str,
        _: Timestamp,
    ) -> Result<Begin, Error> {
        let mut keys = self.0.lock().unwrap();
        match keys.get(&format!("{scope}|{key}")) {
            Some((_, Some(stored))) => Ok(Begin::Replay(stored.clone())),
            Some((_, None)) => Ok(Begin::InProgress),
            None => {
                let id = Uuid::now_v7();
                keys.insert(format!("{scope}|{key}"), (id, None));
                Ok(Begin::Started { id })
            }
        }
    }

    async fn complete(
        &self,
        _: &TenantContext,
        id: Uuid,
        response: StoredResponse,
    ) -> Result<(), Error> {
        for value in self.0.lock().unwrap().values_mut() {
            if value.0 == id {
                value.1 = Some(response.clone());
            }
        }
        Ok(())
    }

    async fn abandon(&self, _: &TenantContext, id: Uuid) -> Result<(), Error> {
        self.0.lock().unwrap().retain(|_, value| value.0 != id);
        Ok(())
    }
}

async fn batch(app: &TestApp, operations: &Value) -> Vec<Value> {
    let answer = app
        .post("/api/v1/kernel/sync/batch")
        .token("ann")
        .json(json!({ "operations": operations }))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    answer.json()["data"].as_array().unwrap().clone()
}

#[tokio::test]
async fn het_gio_giua_lo_gui_lai_khong_ghi_hai_lan() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS", "4")
            .user("ann", 1, &["lot.write"])
            .provide::<dyn IdempotencyStore>(Arc::new(MemoryStore::default()))
            .module(Lot)
            .build()
            .await
            .unwrap();
        let operations = json!([
            {"id": "slow", "method": "POST", "path": "/api/v1/lot/items/slow",
             "idempotency_key": Uuid::now_v7().to_string()},
            {"id": "fast", "method": "POST", "path": "/api/v1/lot/items/fast",
             "idempotency_key": Uuid::now_v7().to_string()},
        ]);
        let slow_before = SLOW_RUNS.load(Ordering::SeqCst);
        let fast_before = FAST_RUNS.load(Ordering::SeqCst);

        // Lần đầu: lệnh chậm bị cắt trước timeout của cả request; lệnh sau chưa bắt đầu thì không chạy.
        let first = batch(&app, &operations).await;
        assert_eq!(first[0]["status"], 503, "{first:?}");
        assert_eq!(first[0]["body"]["code"], "request_timeout", "{first:?}");
        assert_eq!(first[1]["status"], 503, "{first:?}");
        assert_eq!(first[1]["body"]["code"], "request_timeout", "{first:?}");
        assert_eq!(SLOW_RUNS.load(Ordering::SeqCst) - slow_before, 1);
        assert_eq!(FAST_RUNS.load(Ordering::SeqCst) - fast_before, 0);

        // Gửi lại cùng key: lệnh chậm nhận kết quả "không rõ" đã lưu, không chạy lần hai; lệnh nhanh chạy lần đầu.
        let again = batch(&app, &operations).await;
        assert_eq!(again[0]["body"]["code"], "idempotency_result_unknown", "{again:?}");
        assert_eq!(again[1]["status"], 200, "{again:?}");
        assert_eq!(SLOW_RUNS.load(Ordering::SeqCst) - slow_before, 1);
        assert_eq!(FAST_RUNS.load(Ordering::SeqCst) - fast_before, 1);

        // Gửi lại lần nữa: không lệnh nào chạy thêm.
        let third = batch(&app, &operations).await;
        assert_eq!(third[1]["status"], 200, "{third:?}");
        assert_eq!(SLOW_RUNS.load(Ordering::SeqCst) - slow_before, 1);
        assert_eq!(FAST_RUNS.load(Ordering::SeqCst) - fast_before, 1);
    })
    .await
    .unwrap();
}
