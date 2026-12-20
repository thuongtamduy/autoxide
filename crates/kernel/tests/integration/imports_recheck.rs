//! Lượt nhập chạy nền thay người dùng kiểm lại người đó trước mỗi lô (`PrincipalSnapshot::recheck`): thu hồi API key,
//! gỡ permission của importer hay xoá tài khoản giữa chừng thì lượt dừng trước lô kế tiếp (`failed` với
//! `credential_revoked` / `permission_revoked` / `actor_revoked`), không ghi tiếp tới hết file. Không có bộ xác thực
//! thì từ chối ngay lúc tạo. Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::imports::{
    ImportBatch, ImportColumn, ImportContext, ImportHandler, ImportRow, Importer,
};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::Value;
use uuid::Uuid;

const LAB_WRITE: Permission = Permission::new("lab.write", "Add items.");

const COLUMNS: [ImportColumn; 1] =
    [ImportColumn::text("name", "Name of the item.").required().max_length(100)];

const LAB_ITEMS: Importer = Importer::new("lab.items", "Items, one per row.", LAB_WRITE, &COLUMNS);

const ADA: u128 = 2;
const KEY: Uuid = Uuid::from_u128(0x4e7);

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_t_recheck_items", scope = tenant)]
struct Item {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    name: String,
}

/// Việc chạy một lần ngay sau lô đầu tiên đã commit (thu hồi key, gỡ quyền…).
type AfterFirst = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

struct LabImport(AfterFirst);

#[async_trait::async_trait]
impl ImportHandler for LabImport {
    type Row = Item;

    async fn check(&self, context: &ImportContext, row: &ImportRow) -> Result<Item, Error> {
        // Như module thật: kiểm từng dòng bằng quyền của người nhập.
        context.principal().require(&LAB_WRITE)?;
        Ok(Item {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(context.tenant().id()),
            name: row.text("name").unwrap_or_default().to_owned(),
        })
    }

    async fn write(
        &self,
        _: &ImportContext,
        transaction: &TenantTx,
        rows: Vec<Item>,
    ) -> Result<(), Error> {
        transaction.insert_many(rows).exec().await?;
        Ok(())
    }

    async fn after_write(
        &self,
        _: &ImportContext,
        _: &ImportBatch,
        committed: bool,
    ) -> Result<(), Error> {
        if committed && let Some(action) = self.0.lock().unwrap().take() {
            action();
        }
        Ok(())
    }
}

struct Lab(AfterFirst);

impl Module for Lab {
    fn manifest(&self) -> Manifest {
        Manifest::new("lab", "").permissions([LAB_WRITE]).importers([LAB_ITEMS])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.import_handler(&LAB_ITEMS, Arc::new(LabImport(self.0.clone())))
    }
}

async fn app(test: &TestDatabase) -> (TestApp, AfterFirst) {
    let after: AfterFirst = Arc::default();
    let app = TestApp::builder(test)
        .module(Lab(after.clone()))
        .tenant("acme")
        .tenant("beta")
        .user_in("acme", "ada", ADA, &["lab.write"])
        .principal_in(
            "acme",
            "ada-key",
            Principal::new(Uuid::from_u128(ADA), ["lab.write".to_owned()]).via_api_key(KEY),
        )
        // Job kiểm lại người nhập qua bộ xác thực: test đổi người dùng giữa chừng.
        .publish_users()
        .build()
        .await
        .unwrap();
    autoxide_testkit::register_tenant_tables(&["kernel_t_recheck_items"]);
    let all = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    all.sql(
        "CREATE TABLE kernel_t_recheck_items (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, name varchar(100) \
         NOT NULL)",
    )
    .execute()
    .await
    .unwrap();
    all.commit().await.unwrap();
    (app, after)
}

const BASE: &str = "/api/v1/kernel/imports";

async fn drain(app: &TestApp) {
    for _ in 0..20 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
    panic!("jobs keep running");
}

/// Tạo lượt nhập `rows` dòng bằng token `token`; trả ID.
async fn start(app: &TestApp, token: &str, rows: usize) -> String {
    let mut csv = String::from("name\n");
    for n in 0..rows {
        csv.push_str(&format!("item-{n:05}\n"));
    }
    let answer = app
        .request(Method::POST, &format!("{BASE}?importer=lab.items"))
        .token(token)
        .header("content-type", "text/csv")
        .bytes(csv)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
    answer.json()["data"]["id"].as_str().unwrap().to_owned()
}

/// Lượt nhập `id`, đọc trực tiếp từ database (người tạo có thể đã mất quyền xem).
async fn import(app: &TestApp, id: &str) -> Value {
    let tenant = app.tenant("acme").await.unwrap();
    let id: Uuid = id.parse().unwrap();
    let (status, code, written, read): (String, Option<String>, i64, i64) = tenant
        .db()
        .read_latest()
        .sql(
            "SELECT status, error_code, rows_written, rows_read FROM kernel_imports WHERE tenant_id = :tenant AND \
             id = :id",
        )
        .bind("id", id)
        .all()
        .await
        .unwrap()
        .pop()
        .unwrap();
    serde_json::json!({"status": status, "error_code": code, "rows_written": written, "rows_read": read})
}

async fn count(app: &TestApp) -> usize {
    let tenant = app.tenant("acme").await.unwrap();
    tenant.db().read_latest().find::<Item>().all().await.unwrap().len()
}

/// Nhập 5 000 dòng bằng API key; key bị thu hồi sau lô đầu: lượt dừng trước lô hai, chỉ lô đầu (200 dòng) được ghi —
/// người bị thu hồi ghi thêm được nhiều nhất một lô nhỏ.
#[tokio::test]
async fn thu_hoi_key_sau_lo_dau_thi_luot_nhap_dung() {
    TestDatabase::run(async |test| {
        let (app, after) = app(test).await;
        let users = app.users().clone();
        *after.lock().unwrap() = Some(Box::new(move || users.revoke(KEY)));
        let id = start(&app, "ada-key", 5000).await;
        drain(&app).await;
        let run = import(&app, &id).await;
        assert_eq!(run["status"], "failed", "{run}");
        assert_eq!(run["error_code"], "credential_revoked", "{run}");
        assert_eq!(run["rows_written"], 200, "{run}");
        assert_eq!(count(&app).await, 200, "không lô nào sau khi thu hồi được ghi");
    })
    .await
    .unwrap();
}

/// Gỡ permission của importer sau lô đầu: dừng với `permission_revoked`.
#[tokio::test]
async fn go_permission_sau_lo_dau_thi_luot_nhap_dung() {
    TestDatabase::run(async |test| {
        let (app, after) = app(test).await;
        let users = app.users().clone();
        *after.lock().unwrap() = Some(Box::new(move || {
            users.set("ada", Principal::new(Uuid::from_u128(ADA), Vec::<String>::new()));
        }));
        let id = start(&app, "ada", 1200).await;
        drain(&app).await;
        let run = import(&app, &id).await;
        assert_eq!(run["status"], "failed", "{run}");
        assert_eq!(run["error_code"], "permission_revoked", "{run}");
        assert_eq!(run["rows_written"], 200, "{run}");
        assert_eq!(count(&app).await, 200);
    })
    .await
    .unwrap();
}

/// Tài khoản bị xoá (hay khoá) sau lô đầu: dừng với `actor_revoked`.
#[tokio::test]
async fn xoa_tai_khoan_sau_lo_dau_thi_luot_nhap_dung() {
    TestDatabase::run(async |test| {
        let (app, after) = app(test).await;
        let users = app.users().clone();
        *after.lock().unwrap() = Some(Box::new(move || {
            users.remove("ada");
            users.remove("ada-key");
        }));
        let id = start(&app, "ada", 1200).await;
        drain(&app).await;
        let run = import(&app, &id).await;
        assert_eq!(run["status"], "failed", "{run}");
        assert_eq!(run["error_code"], "actor_revoked", "{run}");
        assert_eq!(run["rows_written"], 200, "{run}");
        assert_eq!(count(&app).await, 200);
    })
    .await
    .unwrap();
}

/// Không ai thu hồi gì: lượt nhập lớn chạy hết như trước.
#[tokio::test]
async fn khong_thu_hoi_thi_nhap_het() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let id = start(&app, "ada-key", 1200).await;
        drain(&app).await;
        let run = import(&app, &id).await;
        assert_eq!(run["status"], "succeeded", "{run}");
        assert_eq!(run["rows_written"], 1200, "{run}");
        assert_eq!(count(&app).await, 1200);
    })
    .await
    .unwrap();
}

/// Không module nào công bố bộ xác thực cho module (máy chủ không có module tài khoản): job không kiểm lại được người
/// nhập, nên lượt nhập bị từ chối ngay lúc tạo, trước khi nhận file.
#[tokio::test]
async fn khong_co_bo_xac_thuc_thi_tu_choi_luc_tao() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .module(Lab(Arc::default()))
            .user("ada", ADA, &["lab.write"])
            .build()
            .await
            .unwrap();
        let answer = app
            .request(Method::POST, &format!("{BASE}?importer=lab.items"))
            .token("ada")
            .header("content-type", "text/csv")
            .bytes("name\nx\n")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::FORBIDDEN, "{}", answer.text());
        assert_eq!(answer.json()["code"], "actor_revoked");
    })
    .await
    .unwrap();
}

/// Người vào từ khách khác (nhân sự nền tảng mang `Autoxide-Tenant`) không chạy lượt nhập: lượt nhập ghi về sau ở job
/// nền, và job không có request để kiểm lại lối vào đó (`PrincipalSnapshot::recheck`). Từ chối ngay lúc tạo, rõ lý do
/// và không ghi gì — không nhận file rồi mới hỏng giữa chừng. Cùng người, cùng permission, ở khách của chính mình thì
/// nhập được. Cả REST lẫn MCP.
#[tokio::test]
async fn nguoi_vao_tu_khach_khac_bi_tu_choi_luc_tao_ro_ly_do() {
    TestDatabase::run(async |test| {
        let staff = Principal::new(Uuid::from_u128(ADA), ["lab.write".to_owned()])
            .operating(autoxide_kernel::tenancy::TenantId::from_uuid(Uuid::now_v7()));
        let app = TestApp::builder(test)
            .module(Lab(Arc::default()))
            .tenant("acme")
            .user_in("acme", "ada", ADA, &["lab.write"])
            .principal_in("acme", "staff", staff)
            // Vào qua lần cấp quyền hỗ trợ (bản thật: module `auth`): job cũng không kiểm lại được lần cấp đó.
            .principal_in(
                "acme",
                "support",
                Principal::new(Uuid::from_u128(ADA + 1), ["lab.write".to_owned()]).with_access(
                    autoxide_kernel::access::AccessPath::Support(Uuid::from_u128(0x5)),
                ),
            )
            .publish_users()
            .build()
            .await
            .unwrap();
        autoxide_testkit::register_tenant_tables(&["kernel_t_recheck_items"]);
        let all = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        all.sql(
            "CREATE TABLE kernel_t_recheck_items (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, name \
             varchar(100) NOT NULL)",
        )
        .execute()
        .await
        .unwrap();
        all.commit().await.unwrap();

        for who in ["staff", "support"] {
            let answer = app
                .request(Method::POST, &format!("{BASE}?importer=lab.items"))
                .token(who)
                .header("content-type", "text/csv")
                .bytes("name\nx\n")
                .unchecked()
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::FORBIDDEN, "{who}: {}", answer.text());
            assert_eq!(answer.json()["code"], "actor_revoked");
            assert!(answer.json()["detail"].as_str().unwrap().contains("entered from another tenant"));
            let mcp = app.mcp(who).await.unwrap();
            let arguments = serde_json::json!({"importer": "lab.items", "content": "name\nx\n"});
            let refused = mcp
                .call_tool(autoxide_testkit::tool("kernel.create_import", arguments))
                .await
                .unwrap();
            assert_eq!(refused.is_error, Some(true), "{who}: {refused:?}");
            assert_eq!(refused.structured_content.unwrap()["code"], "actor_revoked");
        }
        drain(&app).await;
        assert_eq!(count(&app).await, 0, "nothing written");

        // Cùng người, ở khách của chính mình: nhập được.
        let id = start(&app, "ada", 3).await;
        drain(&app).await;
        assert_eq!(import(&app, &id).await["status"], "succeeded");
        assert_eq!(count(&app).await, 3);
    })
    .await
    .unwrap();
}

/// Tool mẫu file nhập: cùng nội dung CSV với `GET …/template` của REST, cùng chốt permission của importer.
#[tokio::test]
async fn tool_mau_file_nhap_cung_rest() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let rest = app
            .get(&format!("{BASE}/importers/lab.items/template"))
            .token("ada")
            .send()
            .await
            .unwrap()
            .text();
        let mcp = app.mcp("ada").await.unwrap();
        let arguments = serde_json::json!({"importer": "lab.items"});
        let template = mcp
            .call_tool(autoxide_testkit::tool("kernel.download_import_template", arguments))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(template["data"]["content"], rest.as_str(), "{template}");
        assert_eq!(template["data"]["file_name"], "lab-items.csv");
        let arguments = serde_json::json!({"importer": "nothing.here"});
        let unknown = mcp
            .call_tool(autoxide_testkit::tool("kernel.download_import_template", arguments))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        let rest = app
            .get(&format!("{BASE}/importers/nothing.here/template"))
            .token("ada")
            .unchecked()
            .send()
            .await
            .unwrap()
            .json();
        assert_eq!(unknown["code"], rest["code"], "{unknown}");
    })
    .await
    .unwrap();
}
