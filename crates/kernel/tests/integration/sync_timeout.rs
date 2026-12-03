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
/// Số lần lệnh của bài lưu chậm chạy (biến riêng: hai bài chạy song song).
static SAVED_RUNS: AtomicUsize = AtomicUsize::new(0);
/// Số lần lệnh của bài lưu hỏng tạm thời và bài client bỏ đi chạy.
static RETRY_RUNS: AtomicUsize = AtomicUsize::new(0);
static DROP_RUNS: AtomicUsize = AtomicUsize::new(0);
static DROP_STARTED: AtomicUsize = AtomicUsize::new(0);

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

/// Do something fast, counted apart.
#[autoxide_kernel::http::endpoint(post, path = "/items/saved", permission = "lot.write",
    responses((status = 200, description = "Done.", body = Data<bool>)))]
async fn run_saved(principal: Principal) -> Result<Data<bool>, Error> {
    principal.require(&LOT_WRITE)?;
    SAVED_RUNS.fetch_add(1, Ordering::SeqCst);
    Ok(Data { data: true })
}

/// Do something, counted for the retry test.
#[autoxide_kernel::http::endpoint(post, path = "/items/retry", permission = "lot.write",
    responses((status = 200, description = "Done.", body = Data<bool>)))]
async fn run_retry(principal: Principal) -> Result<Data<bool>, Error> {
    principal.require(&LOT_WRITE)?;
    RETRY_RUNS.fetch_add(1, Ordering::SeqCst);
    Ok(Data { data: true })
}

/// Do something that takes a second.
#[autoxide_kernel::http::endpoint(post, path = "/items/drop", permission = "lot.write",
    responses((status = 200, description = "Done.", body = Data<bool>)))]
async fn run_drop(principal: Principal) -> Result<Data<bool>, Error> {
    principal.require(&LOT_WRITE)?;
    DROP_STARTED.fetch_add(1, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    DROP_RUNS.fetch_add(1, Ordering::SeqCst);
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
        context
            .routes(autoxide_kernel::routes![run_slow, run_fast, run_saved, run_retry, run_drop])?;
        Ok(())
    }
}

/// Nơi lưu idempotency key trong bộ nhớ, cùng giao kèo với module `idempotency`; `slow_save` làm lần lưu kết quả
/// kế tiếp chậm (database bận).
#[derive(Default)]
struct MemoryStore {
    keys: Mutex<HashMap<String, (Uuid, Option<StoredResponse>)>>,
    slow_save: Mutex<Option<std::time::Duration>>,
    /// Số lần lưu kết quả kế tiếp sẽ hỏng (database tạm lỗi).
    failing_saves: AtomicUsize,
}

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
        let mut keys = self.keys.lock().unwrap();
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
        let failing = self.failing_saves.load(Ordering::SeqCst);
        if failing > 0 {
            self.failing_saves.store(failing - 1, Ordering::SeqCst);
            return Err(Error::internal("the database is busy"));
        }
        let delay = self.slow_save.lock().unwrap().take();
        if let Some(delay) = delay {
            tokio::time::sleep(delay).await;
        }
        for value in self.keys.lock().unwrap().values_mut() {
            if value.0 == id {
                value.1 = Some(response.clone());
            }
        }
        Ok(())
    }

    async fn abandon(&self, _: &TenantContext, id: Uuid) -> Result<(), Error> {
        self.keys.lock().unwrap().retain(|_, value| value.0 != id);
        Ok(())
    }
}

async fn send(app: &TestApp, operations: &Value) -> autoxide_testkit::TestResponse {
    app.post("/api/v1/kernel/sync/batch")
        .token("ann")
        .json(json!({ "operations": operations }))
        .send()
        .await
        .unwrap()
}

async fn batch(app: &TestApp, operations: &Value) -> Vec<Value> {
    let answer = send(app, operations).await;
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

#[tokio::test]
async fn luu_ket_qua_cham_van_xong_khi_ca_lo_bi_cat() {
    TestDatabase::run(async |test| {
        let store = Arc::new(MemoryStore::default());
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS", "4")
            .user("ann", 1, &["lot.write"])
            .provide::<dyn IdempotencyStore>(store.clone())
            .module(Lot)
            .build()
            .await
            .unwrap();
        let operations = json!([
            {"id": "fast", "method": "POST", "path": "/api/v1/lot/items/saved",
             "idempotency_key": Uuid::now_v7().to_string()},
        ]);
        let before = SAVED_RUNS.load(Ordering::SeqCst);
        // Lệnh xong ngay nhưng lưu kết quả mất 5 giây: timeout 4 giây của cả lô cắt request giữa lúc lưu.
        *store.slow_save.lock().unwrap() = Some(std::time::Duration::from_secs(5));
        let cut = send(&app, &operations).await;
        assert_eq!(cut.status_code(), StatusCode::SERVICE_UNAVAILABLE, "{}", cut.text());
        // Việc lưu vẫn chạy xong (không bị huỷ cùng request): gửi lại nhận kết quả đã lưu, lệnh không chạy lần hai.
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let again = batch(&app, &operations).await;
        assert_eq!(again[0]["status"], 200, "{again:?}");
        assert_eq!(SAVED_RUNS.load(Ordering::SeqCst) - before, 1, "{again:?}");
    })
    .await
    .unwrap();
}

async fn app_with(test: &TestDatabase, store: Arc<MemoryStore>) -> TestApp {
    TestApp::builder(test)
        .user("ann", 1, &["lot.write"])
        .provide::<dyn IdempotencyStore>(store)
        .module(Lot)
        .build()
        .await
        .unwrap()
}

#[tokio::test]
async fn luu_ket_qua_hong_tam_thoi_thi_thu_lai() {
    TestDatabase::run(async |test| {
        let store = Arc::new(MemoryStore::default());
        let app = app_with(test, store.clone()).await;
        let key = Uuid::now_v7().to_string();
        let before = RETRY_RUNS.load(Ordering::SeqCst);
        // Hai lần lưu đầu hỏng: lần thứ ba lưu được, gửi lại nhận kết quả đã lưu.
        store.failing_saves.store(2, Ordering::SeqCst);
        for _ in 0..2 {
            let answer = app
                .post("/api/v1/lot/items/retry")
                .token("ann")
                .header("idempotency-key", &key)
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        }
        assert_eq!(RETRY_RUNS.load(Ordering::SeqCst) - before, 1);
        assert_eq!(store.failing_saves.load(Ordering::SeqCst), 0);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn client_bo_di_lenh_van_chay_xong_va_luu() {
    TestDatabase::run(async |test| {
        let app = app_with(test, Arc::new(MemoryStore::default())).await;
        let key = Uuid::now_v7().to_string();
        let before = DROP_RUNS.load(Ordering::SeqCst);
        let started = DROP_STARTED.load(Ordering::SeqCst);
        // Client bỏ request (ngắt kết nối) khi lệnh đã bắt đầu: future của request bị huỷ.
        let request =
            app.post("/api/v1/lot/items/drop").token("ann").header("idempotency-key", &key).send();
        tokio::select! {
            _ = request => panic!("the request should still be running"),
            () = async {
                while DROP_STARTED.load(Ordering::SeqCst) == started {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            } => {}
        }
        // Lệnh vẫn chạy xong và kết quả được lưu: gửi lại cùng key (409 khi còn đang chạy) tới khi nhận kết quả đã
        // lưu; lệnh không chạy lần hai.
        let mut again = None;
        for _ in 0..100 {
            let answer = app
                .post("/api/v1/lot/items/drop")
                .token("ann")
                .header("idempotency-key", &key)
                .send()
                .await
                .unwrap();
            if answer.json()["code"] != "idempotency_key_in_progress" {
                again = Some(answer);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let again = again.expect("the first run never finished");
        assert_eq!(again.status_code(), StatusCode::OK, "{}", again.text());
        assert_eq!(DROP_RUNS.load(Ordering::SeqCst) - before, 1);
    })
    .await
    .unwrap();
}
