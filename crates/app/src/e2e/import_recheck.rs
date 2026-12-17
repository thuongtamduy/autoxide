//! Lượt nhập hàng loạt với module `auth` THẬT (không phải bộ xác thực giả của testkit): người nhập được kiểm lại trước
//! mỗi lô bằng `auth` (tài khoản, membership, role, phiên đăng nhập, API key). Thu hồi API key giữa chừng dừng lượt
//! trước lô kế tiếp. In số đo thời gian nhập bằng phiên đăng nhập và bằng API key (`--nocapture`). Chạy trên SQLite
//! và Postgres.

use std::sync::{Arc, Mutex};

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::access::Permission;
use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::imports::{
    ImportBatch, ImportColumn, ImportContext, ImportHandler, ImportRow, Importer,
};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

const PASSWORD: &str = "correct horse battery staple";
const LAB_WRITE: Permission = Permission::new("lab.write", "Add items.");
const COLUMNS: [ImportColumn; 1] =
    [ImportColumn::text("name", "Name of the item.").required().max_length(100)];
const LAB_ITEMS: Importer = Importer::new("lab.items", "Items, one per row.", LAB_WRITE, &COLUMNS);

/// Một dòng nhập hợp lệ (crate `autoxide` không khai `Record`: ghi bằng SQL, một câu cho cả lô).
#[derive(Clone, Debug)]
struct Item {
    id: Uuid,
    name: String,
}

/// Việc chạy một lần ngay sau lô đầu tiên đã commit (thu hồi key).
type AfterFirst = Arc<Mutex<Option<std::pin::Pin<Box<dyn Future<Output = ()> + Send>>>>>;

struct LabImport(AfterFirst);

#[async_trait::async_trait]
impl ImportHandler for LabImport {
    type Row = Item;

    async fn check(&self, context: &ImportContext, row: &ImportRow) -> Result<Item, Error> {
        context.principal().require(&LAB_WRITE)?;
        Ok(Item { id: Uuid::now_v7(), name: row.text("name").unwrap_or_default().to_owned() })
    }

    async fn write(
        &self,
        _: &ImportContext,
        transaction: &TenantTx,
        rows: Vec<Item>,
    ) -> Result<(), Error> {
        let values: Vec<String> =
            (0..rows.len()).map(|n| format!("(:id{n}, :tenant, :name{n})")).collect();
        let mut insert = transaction.sql(&format!(
            "INSERT INTO lab_e2e_items (id, tenant_id, name) VALUES {}",
            values.join(", ")
        ));
        for (n, row) in rows.into_iter().enumerate() {
            insert = insert.bind(&format!("id{n}"), row.id).bind(&format!("name{n}"), row.name);
        }
        insert.execute().await?;
        Ok(())
    }

    async fn after_write(
        &self,
        _: &ImportContext,
        _: &ImportBatch,
        committed: bool,
    ) -> Result<(), Error> {
        let action = if committed { self.0.lock().unwrap().take() } else { None };
        if let Some(action) = action {
            action.await;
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

/// App với mọi module của binary và module thử `lab`; quản trị viên đăng nhập (qua MFA); trả app, phiên, key và ID key.
async fn app(test: &TestDatabase, after: AfterFirst) -> (TestApp, String, String, String) {
    let mut builder = TestApp::builder(test).module(Lab(after));
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    let app = builder.build().await.unwrap();
    autoxide_testkit::register_tenant_tables(&["lab_e2e_items"]);
    let all = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    all.sql(
        "CREATE TABLE lab_e2e_items (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, name varchar(100) NOT NULL)",
    )
    .execute()
    .await
    .unwrap();
    all.commit().await.unwrap();
    let account = NewAccount::new("root@example.com".to_owned(), "Root".to_owned())
        .password(Some(PASSWORD.to_owned()))
        .admin(true);
    app.api::<dyn Accounts>()
        .unwrap()
        .create(&TenantContext::default_on(app.database().clone()), account)
        .await
        .unwrap();
    let slug = app.default_tenant().slug().to_owned();
    let session =
        super::usable::kit::admin_login_in(&app, &slug, "root@example.com", PASSWORD).await;
    let created = app
        .post("/api/v1/auth/api-keys")
        .token(&session)
        .json(json!({"name": "import", "current_password": PASSWORD, "permissions": ["lab.write"]}))
        .send()
        .await
        .unwrap()
        .json();
    let key = created["data"]["key"].as_str().unwrap_or_else(|| panic!("{created}")).to_owned();
    let key_id = created["data"]["id"].as_str().unwrap().to_owned();
    (app, session, key, key_id)
}

/// Tạo lượt nhập `rows` dòng bằng token `token`; trả ID.
async fn start(app: &TestApp, token: &str, rows: usize) -> Uuid {
    let mut csv = String::from("name\n");
    for n in 0..rows {
        csv.push_str(&format!("item-{n:06}\n"));
    }
    let answer = app
        .request(Method::POST, "/api/v1/kernel/imports?importer=lab.items")
        .token(token)
        .header("content-type", "text/csv")
        .bytes(csv)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
    answer.json()["data"]["id"].as_str().unwrap().parse().unwrap()
}

async fn drain(app: &TestApp) {
    for _ in 0..50 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
    panic!("jobs keep running");
}

/// `(status, error_code, rows_written)` của lượt `id`.
async fn outcome(app: &TestApp, id: Uuid) -> (String, Option<String>, i64) {
    app.default_tenant()
        .db()
        .read_latest()
        .sql(
            "SELECT status, error_code, rows_written FROM kernel_imports WHERE tenant_id = :tenant AND \
             id = :id",
        )
        .bind("id", id)
        .all()
        .await
        .unwrap()
        .pop()
        .unwrap()
}

#[tokio::test]
async fn nhap_voi_auth_that_kiem_lai_moi_lo_va_dung_khi_thu_hoi_key() {
    TestDatabase::run(async |test| {
        let after: AfterFirst = Arc::default();
        let (app, session, key, key_id) = app(test, after.clone()).await;

        // Số đo: 10 000 dòng (50 lô, mỗi lô một lần kiểm lại qua `auth`) bằng phiên và bằng API key.
        for (label, token) in [("phiên", session.as_str()), ("API key", key.as_str())] {
            let id = start(&app, token, 10_000).await;
            let started = std::time::Instant::now();
            drain(&app).await;
            let elapsed = started.elapsed();
            assert_eq!(outcome(&app, id).await, ("succeeded".to_owned(), None, 10_000));
            eprintln!(
                "[đo] {:?} nhập 10 000 dòng bằng {label} (auth thật): {} ms",
                test.backend(),
                elapsed.as_millis()
            );
        }

        // Thu hồi key sau lô đầu: lượt dừng trước lô hai với `credential_revoked`.
        // Thu hồi = xoá dòng key (như `DELETE /auth/api-keys/{id}`); `auth` kiểm lại thấy key không còn.
        let database = app.database().clone();
        let key_id: Uuid = key_id.parse().unwrap();
        let revoke = async move {
            let all = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
            all.sql("DELETE FROM auth_api_key WHERE id = :id")
                .bind("id", key_id)
                .execute()
                .await
                .unwrap();
            all.commit().await.unwrap();
        };
        *after.lock().unwrap() = Some(Box::pin(revoke));
        let id = start(&app, &key, 5_000).await;
        drain(&app).await;
        assert_eq!(
            outcome(&app, id).await,
            ("failed".to_owned(), Some("credential_revoked".to_owned()), 200)
        );
    })
    .await
    .unwrap();
}
