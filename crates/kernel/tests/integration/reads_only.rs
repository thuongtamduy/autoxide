//! `Routes::reads_only`: endpoint `POST` chỉ đọc chạy được cho người vào bằng quyền chỉ đọc và khi khách chỉ đọc (trạng
//! thái khách hay gói), như tool MCP cùng việc; `POST` ghi thật ở cùng module, kể cả cùng đường dẫn khác method, vẫn bị
//! từ chối ở mọi đường vào. Cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{State, endpoint};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::response::Data;
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::access::PermissionCatalog;
use autoxide_kernel::unstable::sync::SyncResource;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{FakePlans, TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

// `risk = read` theo tên (`.read`): người chỉ đọc còn giữ. Quyền xem mà mở cả endpoint ghi: đúng chỗ `read_only_access`
// phải chặn.
const READ: Permission = Permission::new("sheets.read", "Read the sheets.");

type Saved = Arc<AtomicUsize>;

/// Check a sheet; stores nothing.
#[endpoint(post, path = "/checks", permission = "sheets.read",
    responses((status = 200, description = "Checked.", body = Data<bool>)))]
async fn check(_: TenantContext, _: Principal) -> Data<bool> {
    Data { data: true }
}

/// Replace the checks: same path as `check`, a real change.
#[endpoint(put, path = "/checks", permission = "sheets.read",
    responses((status = 200, description = "Saved.", body = Data<bool>)))]
async fn replace(State(saved): State<Saved>, _: TenantContext, _: Principal) -> Data<bool> {
    saved.fetch_add(1, Ordering::SeqCst);
    Data { data: true }
}

/// Save a sheet.
#[endpoint(post, path = "/saves", permission = "sheets.read",
    responses((status = 200, description = "Saved.", body = Data<bool>)))]
async fn save(State(saved): State<Saved>, _: TenantContext, _: Principal) -> Data<bool> {
    saved.fetch_add(1, Ordering::SeqCst);
    Data { data: true }
}

struct Sheets(Saved);

impl Module for Sheets {
    fn manifest(&self) -> Manifest {
        Manifest::new("sheets", "").permissions([READ]).unstable(|unstable| {
            unstable.sync_resources([SyncResource::new("sheets", "", READ, "Sheets.")])
        })
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let routes = routes![check].reads_only().merge(routes![replace, save]);
        context.routes(routes.with_state(self.0.clone()))
    }
}

#[tokio::test]
async fn post_chi_doc_chay_khi_chi_duoc_doc_con_ghi_that_thi_khong() {
    TestDatabase::run(async |test| {
        let (saved, plans) = (Saved::default(), FakePlans::default());
        let catalog = PermissionCatalog::new(vec![("sheets", vec![READ])]).unwrap();
        let person = Principal::new(Uuid::from_u128(5), ["sheets.read".to_owned()]);
        let app = TestApp::builder(test)
            .tenant("acme")
            .plans(&plans)
            .user("platform", 9, &["kernel.tenants.manage"])
            .principal_in("acme", "writer", person.clone())
            .principal_in("acme", "viewer", person.read_only(&catalog))
            .module(Sheets(saved.clone()))
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap().id();
        let set_status = async |read_only: bool| {
            let path = format!("/api/v1/kernel/tenants/{acme}");
            let change = json!({"read_only": read_only});
            let answer = app.patch(&path).token("platform").json(change).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        };
        // (cách chỉ đọc, người gọi, mã từ chối của lệnh ghi thật)
        for (label, who, code) in [
            ("access", "viewer", "read_only_access"),
            ("plan", "writer", "tenant_read_only"),
            ("status", "writer", "tenant_read_only"),
        ] {
            plans.set_read_only(acme, label == "plan");
            set_status(label == "status").await;

            let checked = app.post("/api/v1/sheets/checks").token(who).send().await.unwrap();
            assert_eq!(checked.status_code(), StatusCode::OK, "{label}: {}", checked.text());
            for request in [app.post("/api/v1/sheets/saves"), app.put("/api/v1/sheets/checks")] {
                let refused = request.token(who).send().await.unwrap();
                assert_eq!(refused.status_code(), StatusCode::FORBIDDEN, "{label}");
                assert_eq!(refused.json()["code"], code, "{label}");
            }

            // GraphQL và lô đồng bộ chạy thẳng router của module: cùng luật.
            let field = async |name: &str| {
                let query = json!({"query": format!("mutation {{ {name} }}")});
                let answer = app.post("/api/v1/graphql").token(who).json(query).send().await;
                answer.unwrap().json()
            };
            let checked = field("sheets_check").await;
            assert_eq!(checked["data"]["sheets_check"], true, "{label}: {checked}");
            let refused = field("sheets_save").await;
            assert_eq!(refused["errors"][0]["extensions"]["code"], code, "{label}: {refused}");

            let write = |name: &str, method: &str| {
                json!({"id": format!("{method} {name}"), "method": method,
                       "path": format!("/api/v1/sheets/{name}"), "idempotency_key": name})
            };
            let operations =
                json!([write("checks", "POST"), write("saves", "POST"), write("checks", "PUT")]);
            let batch = app
                .post("/api/v1/kernel/sync/batch")
                .token(who)
                .json(json!({ "operations": operations }))
                .send()
                .await
                .unwrap();
            if label == "access" {
                // Người chỉ đọc không gửi được cả lô: lô là lệnh ghi.
                assert_eq!(batch.json()["code"], code, "{}", batch.text());
            } else {
                let results = batch.json()["data"].clone();
                assert_eq!(results[0]["status"], 200, "{label}: {results}");
                for result in [&results[1], &results[2]] {
                    assert_eq!(result["body"]["code"], code, "{label}: {results}");
                }
            }
            assert_eq!(saved.load(Ordering::SeqCst), 0, "{label}: nothing is written");
        }

        // Tài liệu không hứa `tenant_read_only` ở endpoint không trả nó.
        let document = app.get("/api/v1/openapi.json").send().await.unwrap().json();
        let refusal = |path: &str, method: &str| -> String {
            let operation: &Value = &document["paths"][path][method];
            operation["responses"]["403"]["description"].as_str().unwrap().to_owned()
        };
        let checks = "/api/v1/sheets/checks";
        assert!(!refusal(checks, "post").contains("tenant_read_only"));
        assert!(refusal(checks, "put").contains("tenant_read_only"));
        assert!(refusal("/api/v1/sheets/saves", "post").contains("tenant_read_only"));
    })
    .await
    .unwrap();
}
