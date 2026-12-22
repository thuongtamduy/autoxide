//! Lệnh chạy bên trong một request khác (lô ghi đồng bộ, field GraphQL, tool MCP) giữ nguyên lời hứa `no-store` của
//! route: giá trị chỉ trả một lần không vào kho idempotency qua response bao ngoài; lệnh thường vẫn được lưu và phát
//! lại theo key riêng. Chạy trên cả SQLite và Postgres.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{NoStore, Redirect, Routes, State, endpoint};
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::response::Data;
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::idempotency::{Begin, IdempotencyStore, StoredResponse};
use autoxide_kernel::unstable::sync::SyncResource;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{MemoryIdempotencyStore, TestApp, TestDatabase, TestResponse};
use serde_json::{Value, json};
use uuid::Uuid;

const SAFE_WRITE: Permission = Permission::new("safe.write", "Write to the safe.");

/// Phần đầu của mọi giá trị chỉ trả một lần trong bài này.
const ONCE: &str = "shown-once";

/// Một lệnh thường.
#[endpoint(post, path = "/items/plain", permission = "safe.write",
    responses((status = 200, description = "Done.", body = Data<String>)))]
async fn plain() -> Data<String> {
    Data { data: "plain".to_owned() }
}

/// Đánh dấu bằng `Routes::no_store`.
#[endpoint(post, path = "/items/marked", permission = "safe.write",
    responses((status = 200, description = "Done.", body = Data<String>)))]
async fn marked() -> Data<String> {
    Data { data: format!("{ONCE}-marked") }
}

/// Đánh dấu bằng `NoStore` trên chính response.
#[endpoint(post, path = "/items/wrapped", permission = "safe.write",
    responses((status = 200, description = "Done.", body = Data<String>)))]
async fn wrapped() -> NoStore<Data<String>> {
    NoStore(Data { data: format!("{ONCE}-wrapped") })
}

/// Route `no_store` nhưng từ chối: không có gì để giấu.
#[endpoint(post, path = "/items/refused", permission = "safe.write",
    responses((status = 409, description = "Refused; code `safe.closed`.", body = autoxide_kernel::response::Problem)))]
async fn refused() -> Result<Data<String>, Error> {
    Err(Error::conflict("safe.closed", "The safe is closed."))
}

/// Chuyển hướng tới địa chỉ mang giá trị chỉ trả một lần.
#[endpoint(post, path = "/items/moved", permission = "safe.write",
    responses((status = 302, description = "Go on.", headers(("Location" = String, description = "Where to.")))))]
async fn moved() -> Redirect {
    Redirect::found(format!("/next?code={ONCE}-moved"))
}

/// Đếm số lần chạy.
#[endpoint(post, path = "/items/counted", permission = "safe.write",
    responses((status = 200, description = "Done.", body = Data<String>)))]
async fn counted(State(runs): State<Arc<Runs>>) -> Data<String> {
    Data { data: (runs.counted.fetch_add(1, Ordering::SeqCst) + 1).to_string() }
}

/// Tạm lỗi tới khi `ready`.
#[endpoint(post, path = "/items/busy", permission = "safe.write",
    responses((status = 200, description = "Done.", body = Data<String>),
              (status = 503, description = "Busy; code `safe.busy`.", body = autoxide_kernel::response::Problem)))]
async fn busy(State(runs): State<Arc<Runs>>) -> Result<Data<String>, Error> {
    if runs.ready.load(Ordering::SeqCst) {
        Ok(Data { data: "open".to_owned() })
    } else {
        Err(Error::unavailable("safe.busy", "Busy, try again."))
    }
}

/// Trạng thái dùng chung giữa bài test và module.
#[derive(Default)]
struct Runs {
    minted: AtomicUsize,
    counted: AtomicUsize,
    ready: AtomicBool,
}

struct Safe(Arc<Runs>);

impl Module for Safe {
    fn manifest(&self) -> Manifest {
        Manifest::new("safe", "").permissions([SAFE_WRITE]).unstable(|unstable| {
            unstable.sync_resources([SyncResource::new("items", "/items", SAFE_WRITE, "Items.")])
        })
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let kept_out: Routes = routes![marked, refused, moved];
        let shared = routes![counted, busy].with_state(self.0.clone());
        context.routes(kept_out.no_store().merge(routes![plain, wrapped]).merge(shared))?;
        let runs = self.0.clone();
        context.tools([Tool::new(
            "mint",
            "Mint a value shown once.",
            move |_: TenantContext, _: Principal, _: NoInput| {
                runs.minted.fetch_add(1, Ordering::SeqCst);
                async move { Ok::<_, Error>(format!("{ONCE}-tool")) }
            },
        )
        .returns_secret()
        .requires(SAFE_WRITE)])
    }
}

/// Kho của testkit, ghi lại mọi thân được đưa vào kho.
#[derive(Default)]
struct Recording {
    inner: MemoryIdempotencyStore,
    saved: Mutex<Vec<String>>,
}

impl Recording {
    fn saved(&self) -> Vec<String> {
        self.saved.lock().unwrap().clone()
    }
}

#[autoxide_kernel::async_trait]
impl IdempotencyStore for Recording {
    async fn begin(
        &self,
        tenant: &TenantContext,
        scope: &str,
        key: &str,
        fingerprint: &str,
        locked_until: Timestamp,
    ) -> Result<Begin, Error> {
        self.inner.begin(tenant, scope, key, fingerprint, locked_until).await
    }

    async fn complete(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        response: StoredResponse,
    ) -> Result<bool, Error> {
        self.saved.lock().unwrap().push(String::from_utf8_lossy(&response.body).into_owned());
        self.inner.complete(tenant, id, response).await
    }

    async fn abandon(&self, tenant: &TenantContext, id: Uuid) -> Result<bool, Error> {
        self.inner.abandon(tenant, id).await
    }
}

async fn app(test: &TestDatabase) -> (TestApp, Arc<Recording>, Arc<Runs>) {
    let store = Arc::new(Recording::default());
    let runs = Arc::new(Runs::default());
    let app = TestApp::builder(test)
        .user("ann", 1, &["safe.write"])
        .provide::<dyn IdempotencyStore>(store.clone())
        .module(Safe(runs.clone()))
        .build()
        .await
        .unwrap();
    (app, store, runs)
}

/// Các lệnh `names`, mỗi lệnh một key mới.
fn operations(names: &[&str]) -> Value {
    names
        .iter()
        .map(|name| {
            json!({"id": name, "method": "POST", "path": format!("/api/v1/safe/items/{name}"),
                   "idempotency_key": Uuid::now_v7().to_string()})
        })
        .collect()
}

async fn batch(app: &TestApp, key: &str, operations: &Value) -> TestResponse {
    app.post("/api/v1/kernel/sync/batch")
        .token("ann")
        .header("idempotency-key", key)
        .json(json!({ "operations": operations }))
        .send()
        .await
        .unwrap()
}

/// Lô không vào kho; gửi lại cùng header thì từng lệnh trả lời theo key riêng: lệnh thường phát lại, lệnh `no-store` 409.
#[tokio::test]
async fn lo_khong_vao_kho_va_tung_lenh_tra_loi_theo_key_rieng() {
    TestDatabase::run(async |test| {
        let (app, store, _) = app(test).await;
        for names in [["marked", "plain"], ["plain", "wrapped"], ["moved", "refused"]] {
            let key = Uuid::now_v7().to_string();
            let sent = operations(&names);
            let first = batch(&app, &key, &sent).await;
            assert_eq!(first.status_code(), StatusCode::OK, "{names:?}: {}", first.text());
            assert_eq!(first.header("cache-control"), "no-store", "{names:?}");
            assert!(first.text().contains(ONCE), "{names:?}: {}", first.text());

            let again = batch(&app, &key, &sent).await;
            assert_eq!(again.status_code(), StatusCode::OK, "{names:?}: {}", again.text());
            assert!(!again.text().contains(ONCE), "{names:?}: {}", again.text());
            for (index, name) in names.iter().enumerate() {
                let (before, now) = (&first.json()["data"][index], &again.json()["data"][index]);
                if ["plain", "refused"].contains(name) {
                    assert_eq!(now, before, "{name}");
                } else {
                    assert_eq!(now["body"]["code"], "idempotency_result_not_kept", "{name}: {now}");
                }
            }
        }
        let saved = store.saved();
        // Chỉ sáu lệnh con ghi vào kho, không lô nào.
        assert_eq!(saved.len(), 6, "{saved:?}");
        assert!(!saved.iter().any(|kept| kept.contains(ONCE)), "{saved:?}");
    })
    .await
    .unwrap();
}

/// Lệnh lỗi tạm trong lô: gửi lại cùng header thì chạy, lệnh đã xong không chạy lần hai.
#[tokio::test]
async fn gui_lai_lo_cung_header_thi_lenh_loi_tam_chay() {
    TestDatabase::run(async |test| {
        let (app, _, runs) = app(test).await;
        let key = Uuid::now_v7().to_string();
        let sent = operations(&["counted", "busy"]);
        let first = batch(&app, &key, &sent).await.json();
        assert_eq!(first["data"][0]["body"]["data"], "1", "{first}");
        assert_eq!(first["data"][1]["body"]["code"], "safe.busy", "{first}");
        runs.ready.store(true, Ordering::SeqCst);
        let again = batch(&app, &key, &sent).await.json();
        assert_eq!(again["data"][0]["body"]["data"], "1", "{again}");
        assert_eq!(again["data"][1]["body"]["data"], "open", "{again}");
    })
    .await
    .unwrap();
}

/// Gọi thẳng: chuyển hướng `no-store` cũng không được lưu.
#[tokio::test]
async fn chuyen_huong_no_store_khong_vao_kho() {
    TestDatabase::run(async |test| {
        let (app, store, _) = app(test).await;
        for status in [StatusCode::FOUND, StatusCode::CONFLICT] {
            let answer = app
                .post("/api/v1/safe/items/moved")
                .token("ann")
                .header("idempotency-key", "moved-once")
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), status, "{}", answer.text());
            assert_eq!(answer.header("location").contains(ONCE), status == StatusCode::FOUND);
        }
        assert_eq!(store.saved().len(), 1);
        assert!(!store.saved()[0].contains(ONCE));
    })
    .await
    .unwrap();
}

/// Hai đường khác chạy lệnh trong tiến trình: field GraphQL và tool MCP.
#[tokio::test]
async fn graphql_va_mcp_khong_vao_kho() {
    TestDatabase::run(async |test| {
        let (app, store, runs) = app(test).await;
        let field_key = Uuid::now_v7().to_string();
        let query = "mutation($key: String) { safe_marked(idempotency_key: $key) }";
        for shown in [true, false] {
            let answer = app
                .post("/api/v1/graphql")
                .token("ann")
                .header("idempotency-key", "outer-graphql")
                .json(json!({"query": query, "variables": {"key": field_key}}))
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            assert_eq!(answer.header("cache-control"), "no-store");
            assert_eq!(answer.text().contains(ONCE), shown, "{}", answer.text());
        }
        for status in [StatusCode::OK, StatusCode::CONFLICT] {
            let answer = app
                .post("/mcp")
                .token("ann")
                .host("localhost")
                .header("accept", "application/json, text/event-stream")
                .header("idempotency-key", "outer-mcp")
                .json(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                             "params": {"name": "safe.mint", "arguments": {}}}))
                .unchecked()
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), status, "{}", answer.text());
            assert_eq!(answer.text().contains(ONCE), status == StatusCode::OK);
        }
        assert_eq!(runs.minted.load(Ordering::SeqCst), 1);
        let saved = store.saved();
        assert_eq!(saved.len(), 2, "{saved:?}");
        assert!(!saved.iter().any(|body| body.contains(ONCE)), "{saved:?}");
    })
    .await
    .unwrap();
}
