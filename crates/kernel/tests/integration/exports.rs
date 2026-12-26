//! Xuất dữ liệu hàng loạt chạy nền: đọc theo trang bằng quyền của người xuất, file CSV chặn công thức và nhập lại được đúng
//! giá trị, chỉ người xuất tải được, quyền bị thu hồi hay thu hẹp giữa chừng / sau đó thì không giao file, cách ly khách, xoá
//! theo người, hết hạn, file mồ côi, lần chạy bị thay, tách khách, MCP cùng service. Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{ActorKind, Permission, Principal};
use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Event, EventInfo, Outbox};
use autoxide_kernel::exports::{
    ExportColumn, ExportContext, ExportFilter, ExportHandler, ExportRow, Exporter,
};
use autoxide_kernel::imports::{
    ColumnKind, ImportColumn, ImportContext, ImportHandler, ImportRow, Importer,
};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::privacy::USER_DELETED;
use autoxide_kernel::tenancy::{OrgId, root_of};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::job::Deferred;
use autoxide_kernel::unstable::storage::Storage;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{MemoryStorage, TestApp, TestDatabase, tool};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

const LAB_READ: Permission = Permission::new("lab.read", "Read items.");
const LAB_WRITE: Permission = Permission::new("lab.write", "Add items.");
/// Mở thêm cột `cost`: một permission kernel không biết là exporter có dùng.
const LAB_COST: Permission = Permission::new("lab.cost", "See costs.");

const EXPORT_COLUMNS: [ExportColumn; 3] = [
    ExportColumn::text("name", "Name of the item."),
    ExportColumn::new("qty", ColumnKind::Integer, "How many."),
    ExportColumn::new("cost", ColumnKind::Integer, "What it costs."),
];
const EXPORT_FILTERS: [ExportFilter; 5] = [
    ExportFilter::text("name", "Only items with one of these names.").many(),
    ExportFilter::choice("stock", &["some", "none"], "Only items with or without a quantity."),
    // `LabItems` cố ý quên đọc.
    ExportFilter::boolean("forgotten", "A filter the handler does not apply."),
    // `LabItems` cố ý chỉ đọc ở trang đầu.
    ExportFilter::boolean("first_page", "A filter the handler applies to the first page only."),
    // `LabItems` trả lỗi có chép giá trị của `name`.
    ExportFilter::choice(
        "fails",
        &["refused", "built", "code", "broken", "down", "moving", "put_off"],
        "How it fails.",
    ),
];
const LAB_EXPORT: Exporter =
    Exporter::new("lab.items", "Items.", LAB_READ, &EXPORT_COLUMNS).filters(&EXPORT_FILTERS);

const IMPORT_COLUMNS: [ImportColumn; 2] = [
    ImportColumn::text("name", "Name.").required(),
    ImportColumn::new("qty", ColumnKind::Integer, "Qty."),
];
const LAB_IMPORT: Importer = Importer::new("lab.items", "Items.", LAB_WRITE, &IMPORT_COLUMNS);

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_t_export_items", scope = tenant)]
struct Item {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    name: String,
    qty: Option<i64>,
}

type Hook = std::pin::Pin<Box<dyn Future<Output = ()> + Send>>;
/// Việc chạy một lần ngay sau khi trang đầu đã đọc.
type AfterFirst = Arc<Mutex<Option<Hook>>>;

struct LabItems(AfterFirst);

/// Lỗi của handler chép `value`, đủ chỗ một lỗi mang được chữ.
fn repeating(how: &str, value: &str) -> Error {
    match how {
        "refused" => Error::not_found("lab.name_not_found", "There is no item `{name}`.")
            .with_param("name", value),
        "built" => Error::conflict("lab.odd", format!("Item {value} is odd.")),
        "code" => Error::conflict(format!("lab.{value}"), "Odd."),
        "moving" => Error::conflict("tenant_moving", format!("{value} is moving")),
        "put_off" => Error::conflict("lab.wait", format!("{value} waits"))
            .with_source(Deferred::by(std::time::Duration::from_secs(600))),
        "broken" => Error::internal(format!("cannot read {value}")),
        _ => Error::unavailable("lab.down", "Down.").with_source(format!("{value} is down")),
    }
}

#[async_trait::async_trait]
impl ExportHandler for LabItems {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        let principal = context.principal();
        principal.require(&LAB_READ)?;
        let cost = principal.has(&LAB_COST);
        let read = context.tenant().db().read();
        let mut find = read.find::<Item>();
        if let Some(how) = context.filters().text("fails")? {
            return Err(repeating(how, context.filters().texts("name")?.unwrap_or_default()[0]));
        }
        if let Some(names) = context.filters().texts("name")? {
            find = find.filter(Item::NAME.is_in(names.into_iter().map(str::to_owned)));
        }
        match context.filters().text("stock")? {
            Some("some") => find = find.filter(Item::QTY.is_not_null()),
            Some(_) => find = find.filter(Item::QTY.is_null()),
            None => {}
        }
        if page.cursor().is_none() {
            context.filters().boolean("first_page")?;
        }
        let page = find.page(Item::ID, page).await?;
        let hook = self.0.lock().unwrap().take();
        if let Some(hook) = hook {
            hook.await;
        }
        Ok(page.map(|item| {
            ExportRow::new()
                .with("name", item.name)
                .with("qty", item.qty)
                .with("cost", cost.then_some(7))
        }))
    }
}

struct LabImport;

#[async_trait::async_trait]
impl ImportHandler for LabImport {
    type Row = (String, Option<i64>);

    async fn check(&self, _: &ImportContext, row: &ImportRow) -> Result<Self::Row, Error> {
        Ok((row.text("name").unwrap_or_default().to_owned(), row.integer("qty")))
    }

    async fn write(
        &self,
        context: &ImportContext,
        write: &TenantTx,
        rows: Vec<Self::Row>,
    ) -> Result<(), Error> {
        let tenant_id = TenantKey::new(context.tenant().id());
        let rows =
            rows.into_iter().map(|(name, qty)| Item { id: Uuid::now_v7(), tenant_id, name, qty });
        write.insert_many(rows).exec().await?;
        Ok(())
    }
}

struct Lab(AfterFirst);

impl Module for Lab {
    fn manifest(&self) -> Manifest {
        Manifest::new("lab", "")
            .permissions([LAB_READ, LAB_WRITE, LAB_COST])
            .exporters([LAB_EXPORT])
            .importers([LAB_IMPORT])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.export_handler(&LAB_EXPORT, Arc::new(LabItems(self.0.clone())))?;
        context.import_handler(&LAB_IMPORT, Arc::new(LabImport))
    }
}

/// Module tài khoản giả: phát `auth.user_deleted`.
#[derive(Default)]
struct Accounts(Arc<Mutex<Option<Outbox>>>);

#[derive(Serialize)]
struct UserDeleted {
    before: Value,
}

impl Event for UserDeleted {
    const NAME: &'static str = USER_DELETED;
}

impl Module for Accounts {
    fn manifest(&self) -> Manifest {
        use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};
        Manifest::new("auth", "")
            .migrations(|| {
                vec![autoxide_testkit::migration(
                    "m0001_events",
                    |plan| helper_tables(plan, "auth", &[HelperTable::Events]),
                    |plan| drop_helper_tables(plan, "auth", &[HelperTable::Events]),
                )]
            })
            .events([EventInfo::new(USER_DELETED, "An account was deleted.")])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.0.lock().unwrap() = Some(context.kernel::<Outbox>()?);
        Ok(())
    }
}

const ADA: u128 = 2;
const KEY: Uuid = Uuid::from_u128(0x4e7);

mod filters;
mod life;
mod reach;

struct Bench {
    app: TestApp,
    store: Arc<MemoryStorage>,
    after: AfterFirst,
    outbox: Outbox,
}

fn person(id: u128, permissions: &[&str]) -> Principal {
    Principal::new(Uuid::from_u128(id), permissions.iter().map(|name| (*name).to_owned()))
}

async fn bench(test: &TestDatabase) -> Bench {
    let (store, after) = (Arc::new(MemoryStorage::new()), AfterFirst::default());
    let accounts = Accounts::default();
    let slot = accounts.0.clone();
    let app = TestApp::builder(test)
        .module(Lab(after.clone()))
        .module(accounts)
        .provide::<dyn Storage>(store.clone())
        .tenant("acme")
        .tenant("beta")
        .placement("spare")
        .user_in("acme", "ada", ADA, &["lab.read", "lab.write", "lab.cost"])
        .user_in("acme", "bob", 3, &["lab.read", "lab.cost"])
        .user_in("acme", "boss", 4, &["lab.read", "lab.cost", "kernel.exports.manage"])
        .user_in("acme", "guest", 5, &[])
        .principal_in("acme", "ada-key", person(ADA, &["lab.read"]).via_api_key(KEY))
        .principal_in("acme", "ada-weak", person(ADA, &[]).via_api_key(Uuid::from_u128(10)))
        .principal_in(
            "acme",
            "ada-fenced",
            person(ADA, &["lab.read"])
                .via_api_key(Uuid::from_u128(11))
                .with_record_fence(["notes.read".to_owned()]),
        )
        .principal_in(
            "acme",
            "ada-unit",
            person(ADA, &["lab.read"])
                .via_api_key(Uuid::from_u128(12))
                .with_fence(OrgId::from_uuid(Uuid::from_u128(0x0a1))),
        )
        .principal_in(
            "acme",
            "ada-viewed",
            person(ADA, &["lab.read"]).viewed_by(Uuid::from_u128(4)),
        )
        .principal_in(
            "acme",
            "robot",
            person(ADA, &["lab.read", "lab.cost"])
                .via_api_key(Uuid::from_u128(9))
                .with_actor_kind(ActorKind::Agent),
        )
        .user_in("beta", "eve", 6, &["lab.read", "lab.write", "kernel.exports.manage"])
        .publish_users()
        .build()
        .await
        .unwrap();
    autoxide_testkit::register_tenant_tables(&["kernel_t_export_items"]);
    let all = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    all.sql("CREATE TABLE kernel_t_export_items (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, name text NOT NULL, qty bigint)")
        .execute()
        .await
        .unwrap();
    all.commit().await.unwrap();
    let outbox = slot.lock().unwrap().clone().unwrap();
    Bench { app, store, after, outbox }
}

const BASE: &str = "/api/v1/kernel/exports";

impl Bench {
    /// Thêm món theo thứ tự.
    async fn seed(&self, slug: &str, items: impl IntoIterator<Item = (String, Option<i64>)>) {
        let tenant = self.app.tenant(slug).await.unwrap();
        let tenant_id = TenantKey::new(tenant.id());
        let rows: Vec<Item> = items
            .into_iter()
            .map(|(name, qty)| Item { id: Uuid::now_v7(), tenant_id, name, qty })
            .collect();
        let write = tenant.db().begin_write().await.unwrap();
        for chunk in rows.chunks(200) {
            write.insert_many(chunk.to_vec()).exec().await.unwrap();
        }
        write.commit().await.unwrap();
    }

    async fn numbered(&self, count: i64) {
        self.seed("acme", (0..count).map(|n| (format!("item-{n:04}"), Some(n)))).await;
    }

    async fn send(&self, method: Method, token: &str, path: &str) -> (StatusCode, Value) {
        let request = self.app.request(method, &format!("{BASE}{path}")).token(token);
        let answer = request.send().await.unwrap();
        let body = answer.text();
        (answer.status_code(), serde_json::from_str(&body).unwrap_or(Value::Null))
    }

    async fn create(&self, token: &str) -> (StatusCode, Value) {
        let answer = self
            .app
            .post(BASE)
            .token(token)
            .json(json!({"exporter": "lab.items"}))
            .send()
            .await
            .unwrap();
        (answer.status_code(), answer.json())
    }

    async fn drain(&self) {
        for _ in 0..30 {
            if self.app.run_jobs().await.unwrap() == 0 {
                return;
            }
        }
        panic!("jobs keep running");
    }

    /// Xuất bằng `token` tới hết job; trả lượt.
    async fn export(&self, token: &str) -> Value {
        let (status, created) = self.create(token).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!(created["data"]["status"], "queued");
        self.drain().await;
        let row = self.row(created["data"]["id"].as_str().unwrap()).await;
        row.unwrap_or(created["data"].clone())
    }

    /// Lượt `id`, đọc thẳng từ database (người xuất có thể không còn xem được).
    async fn row(&self, id: &str) -> Option<Value> {
        let tenant = self.app.tenant("acme").await.unwrap();
        let rows: Vec<(String, Option<String>, i64, Option<Uuid>)> = tenant
            .db()
            .read_latest()
            .sql("SELECT status, error_code, rows_written, attempt FROM kernel_exports WHERE tenant_id = :tenant AND id = :id")
            .bind("id", id.parse::<Uuid>().unwrap())
            .all()
            .await
            .unwrap();
        rows.into_iter().next().map(|(status, code, rows, attempt)| {
            json!({"id": id, "status": status, "error": code, "rows": rows, "attempt": attempt})
        })
    }

    async fn download(&self, token: &str, id: &str) -> (StatusCode, String) {
        let answer =
            self.app.get(&format!("{BASE}/{id}/download")).token(token).send().await.unwrap();
        (answer.status_code(), answer.text())
    }

    async fn refused(&self, token: &str, id: &str) -> (StatusCode, String) {
        let (status, body) = self.download(token, id).await;
        let body: Value = serde_json::from_str(&body).unwrap();
        (status, body["code"].as_str().unwrap().to_owned())
    }

    /// Khoá của mọi file xuất trong kho.
    async fn files(&self) -> Vec<String> {
        let keys = self.store.keys().await.unwrap();
        keys.into_iter().filter(|key| key.contains("row-exports/")).collect()
    }

    async fn count(&self, sql: &str) -> i64 {
        let rows: Vec<(i64,)> = autoxide_testkit::all_tenants(self.app.database())
            .read_latest()
            .sql(sql)
            .all()
            .await
            .unwrap();
        rows[0].0
    }

    async fn execute(&self, sql: &str) {
        execute(self.app.database().clone(), sql.to_owned()).await;
    }

    fn after_first(&self, hook: impl Future<Output = ()> + Send + 'static) {
        *self.after.lock().unwrap() = Some(Box::pin(hook));
    }
}

async fn execute(database: autoxide_kernel::database::Database, sql: String) {
    let all = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
    all.sql(&sql).execute().await.unwrap();
    all.commit().await.unwrap();
}

/// Mọi job đang chờ tới hạn ngay.
const JOBS_DUE: &str = "UPDATE kernel_jobs SET run_at = created_at WHERE completed_at IS NULL";
const DOWNLOADS: &str =
    "SELECT COUNT(*) FROM kernel_events WHERE name = 'kernel.export_downloaded'";

#[tokio::test]
async fn xuat_nhieu_trang_chan_cong_thuc_va_nhap_lai_dung_gia_tri() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        let odd = [
            "=HYPERLINK(\"http://x\")",
            "+84901234567",
            "-1",
            "@cmd",
            "'=đã chặn sẵn",
            "''",
            "a,b",
            "say \"hi\"",
            "hai\ndòng",
            "\u{a0}=1",
            "bình thường",
        ];
        bench.seed("acme", odd.iter().map(|name| ((*name).to_owned(), Some(-5)))).await;
        // 11 + 440 dòng: ba trang.
        bench.numbered(440).await;
        bench.seed("beta", [("của beta".to_owned(), Some(1))]).await;

        let listed = bench.send(Method::GET, "ada", "/exporters").await.1;
        assert_eq!(listed["data"][0]["key"], "lab.items", "{listed}");
        assert_eq!(listed["data"][0]["columns"][1]["type"], "integer");
        let export = bench.export("ada").await;
        assert_eq!(
            (&export["status"], &export["rows"]),
            (&json!("succeeded"), &json!(451)),
            "{export}"
        );
        let id = export["id"].as_str().unwrap();
        let (_, view) = bench.send(Method::GET, "ada", &format!("/{id}")).await;
        assert!(view["data"]["file_size"].as_i64().unwrap() > 0, "{view}");

        let path = format!("{BASE}/{id}/download");
        let head = bench.app.request(Method::HEAD, &path).token("ada").send().await.unwrap();
        assert_eq!(head.status_code(), StatusCode::OK);
        assert_eq!(bench.count(DOWNLOADS).await, 0, "HEAD is not a download");
        let answer = bench.app.get(&path).token("ada").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert!(answer.header("content-type").starts_with("text/csv"));
        assert!(answer.header("content-disposition").contains("lab-items-"));
        assert_eq!(answer.header("cache-control"), "private, no-store");
        assert_eq!(bench.count(DOWNLOADS).await, 1);
        let text = answer.text();
        assert!(text.starts_with("\u{feff}name,qty,cost\r\n"), "{}", &text[..40]);
        // Chữ là công thức thì có `'`; số âm vẫn là số.
        assert!(text.contains("\"'=HYPERLINK(\"\"http://x\"\")\",-5,7\r\n"), "{}", &text[..300]);
        assert!(text.contains("'+84901234567,-5,7\r\n") && text.contains("'@cmd,-5,7\r\n"));
        assert!(!text.contains("của beta"), "khách khác không lọt vào file");

        // Nhập lại chính file đó ở khách khác: đúng từng giá trị, kể cả chữ vốn có sẵn `'`.
        bench.execute("DELETE FROM kernel_t_export_items WHERE name = 'của beta'").await;
        let answer = bench
            .app
            .request(Method::POST, "/api/v1/kernel/imports?importer=lab.items")
            .token("eve")
            .header("content-type", "text/csv")
            .bytes(text)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
        bench.drain().await;
        let beta = bench.app.tenant("beta").await.unwrap();
        let back = beta.db().read_latest().find::<Item>().order_asc(Item::ID).all().await.unwrap();
        assert_eq!(back.len(), 451);
        let mut names: Vec<&str> = back.iter().map(|item| item.name.as_str()).collect();
        names.sort_unstable();
        for name in odd {
            // Khung nhập bỏ khoảng trắng hai đầu của mọi ô.
            assert!(names.binary_search(&name.trim()).is_ok(), "missing {name:?}");
        }
        assert_eq!(back.iter().filter(|item| item.qty == Some(-5)).count(), odd.len());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chi_nguoi_xuat_tai_duoc_va_cach_ly_khach() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        bench.numbered(3).await;
        let (status, refused) = bench.create("guest").await;
        assert_eq!(
            (status, &refused["code"]),
            (StatusCode::FORBIDDEN, &json!("permission_denied"))
        );
        assert_eq!(bench.send(Method::GET, "guest", "/exporters").await.1["data"], json!([]));
        let answer = bench
            .app
            .post(BASE)
            .token("ada")
            .json(json!({"exporter": "lab.nothing"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.json()["code"], "export_exporter_not_found");

        let export = bench.export("ada").await;
        let id = export["id"].as_str().unwrap();
        let path = format!("/{id}");
        // Cùng khách, cùng quyền, không phải người xuất: như không có. Khách khác, kể cả quản lý lượt xuất: cũng vậy.
        for token in ["bob", "guest", "eve"] {
            assert_eq!(
                bench.send(Method::GET, token, &path).await.0,
                StatusCode::NOT_FOUND,
                "{token}"
            );
            assert_eq!(
                bench.refused(token, id).await,
                (StatusCode::NOT_FOUND, "export_not_found".to_owned()),
                "{token}"
            );
            assert_eq!(
                bench.send(Method::DELETE, token, &path).await.0,
                StatusCode::NOT_FOUND,
                "{token}"
            );
            assert_eq!(bench.send(Method::GET, token, "").await.1["data"], json!([]), "{token}");
        }
        // Người quản lý lượt xuất thấy lượt, không tải được file.
        assert_eq!(bench.send(Method::GET, "boss", &path).await.0, StatusCode::OK);
        assert_eq!(
            bench.refused("boss", id).await,
            (StatusCode::FORBIDDEN, "export_not_yours".to_owned())
        );
        assert_eq!(bench.download("ada", id).await.0, StatusCode::OK);
        // Xoá: hết lượt, hết file, có event.
        assert_eq!(bench.files().await.len(), 1);
        assert_eq!(bench.send(Method::DELETE, "boss", &path).await.0, StatusCode::NO_CONTENT);
        assert!(bench.files().await.is_empty());
        assert_eq!(bench.send(Method::GET, "ada", &path).await.0, StatusCode::NOT_FOUND);
        let deleted = "SELECT COUNT(*) FROM kernel_events WHERE name = 'kernel.export_deleted'";
        assert_eq!(bench.count(deleted).await, 1);
    })
    .await
    .unwrap();
}

/// Quyền kiểm lại lúc chạy: thu hồi trước hay giữa lượt thì lượt hỏng, không còn file nào trong kho.
#[tokio::test]
async fn quyen_bi_thu_hoi_hay_thu_hep_luc_chay_thi_khong_co_file() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        bench.numbered(450).await;
        let users = bench.app.users().clone();
        // Trước khi job chạy: mất permission.
        let (_, created) = bench.create("bob").await;
        users.set("bob", person(3, &[]));
        bench.drain().await;
        let row = bench.row(created["data"]["id"].as_str().unwrap()).await.unwrap();
        assert_eq!(
            (&row["status"], &row["error"]),
            (&json!("failed"), &json!("permission_revoked")),
            "{row}"
        );

        // Sau trang đầu: key bị thu hồi; permission khác (mở cột `cost`) bị gỡ — trang đầu đã có cột đó.
        let revoked = users.clone();
        bench.after_first(async move { revoked.revoke(KEY) });
        let row = bench.export("ada-key").await;
        assert_eq!(
            (&row["status"], &row["error"]),
            (&json!("failed"), &json!("credential_revoked")),
            "{row}"
        );
        let narrowed = users.clone();
        bench.after_first(async move { narrowed.set("ada", person(ADA, &["lab.read"])) });
        // Token của cùng người còn quyền cũ thì bộ xác thực giả vẫn tìm ra quyền đó: bỏ hết.
        users.remove("robot");
        users.remove("ada-key");
        let row = bench.export("ada").await;
        assert_eq!(
            (&row["status"], &row["error"]),
            (&json!("failed"), &json!("export_access_narrowed")),
            "{row}"
        );
        assert!(bench.files().await.is_empty(), "{:?}", bench.files().await);
        let (status, code) = bench.refused("ada", row["id"].as_str().unwrap()).await;
        assert_eq!((status, code.as_str()), (StatusCode::CONFLICT, "export_not_ready"));
    })
    .await
    .unwrap();
}

/// File đã xong mà quyền hẹp đi sau đó (hay người đó quay lại bằng một API key hẹp hơn): không giao file cũ.
#[tokio::test]
async fn quyen_hep_di_sau_khi_xong_thi_khong_tai_duoc() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        bench.numbered(2).await;
        let users = bench.app.users().clone();
        users.remove("robot");
        let export = bench.export("ada").await;
        let id = export["id"].as_str().unwrap();
        // Key của chính người đó, thiếu `lab.cost`.
        let narrowed = (StatusCode::FORBIDDEN, "export_access_narrowed".to_owned());
        assert_eq!(bench.refused("ada-key", id).await, narrowed);
        assert_eq!(bench.download("ada", id).await.0, StatusCode::OK);
        users.set("ada", person(ADA, &["lab.read"]));
        assert_eq!(bench.refused("ada", id).await, narrowed);
        // Thêm quyền thì không sao.
        users.set(
            "ada",
            person(ADA, &["lab.read", "lab.cost", "lab.write", "kernel.exports.manage"]),
        );
        assert_eq!(bench.download("ada", id).await.0, StatusCode::OK);
        users.set("ada", person(ADA, &["lab.cost"]));
        assert_eq!(bench.refused("ada", id).await.0, StatusCode::FORBIDDEN);
        // Phạm vi nút: từ cả khách xuống một nút.
        let tenant = bench.app.tenant("acme").await.unwrap();
        let unit = autoxide_kernel::access::Grant::new(
            root_of(tenant.id()),
            autoxide_kernel::access::Scope::Tenant,
        );
        let grants = ["lab.read", "lab.cost", "lab.write"].map(|name| (name.to_owned(), unit));
        users.set(
            "ada",
            Principal::with_grants(Uuid::from_u128(ADA), grants)
                .with_fence(OrgId::from_uuid(Uuid::now_v7())),
        );
        assert_eq!(bench.refused("ada", id).await, narrowed);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn mcp_cung_service_voi_rest() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        bench.seed("acme", [("=1+1".to_owned(), None)]).await;
        let mcp = bench.app.mcp("robot").await.unwrap();
        let call = async |name: &str, input: Value| {
            let answer = mcp.call_tool(tool(name, input)).await.unwrap();
            answer.structured_content.unwrap_or_else(|| {
                let text = serde_json::to_value(&answer.content).unwrap();
                serde_json::from_str(text[0]["text"].as_str().unwrap()).unwrap()
            })
        };
        assert_eq!(call("kernel.list_exporters", json!({})).await["data"][0]["key"], "lab.items");
        let created = call("kernel.create_export", json!({"exporter": "lab.items"})).await;
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        assert_eq!(
            call("kernel.download_export", json!({"id": id})).await["code"],
            "export_not_ready"
        );
        bench.drain().await;
        assert_eq!(
            call("kernel.get_export", json!({"id": id})).await["data"]["status"],
            "succeeded"
        );
        assert_eq!(call("kernel.list_exports", json!({})).await["data"][0]["id"], id);
        let file = call("kernel.download_export", json!({"id": id})).await;
        assert_eq!(file["data"]["content"], "name,qty,cost\r\n'=1+1,,7\r\n", "{file}");
        assert_eq!(bench.count(DOWNLOADS).await, 1);
        // Agent xoá: phải có người duyệt, như REST.
        assert_eq!(
            call("kernel.delete_export", json!({"id": id})).await["code"],
            "approval_required"
        );
        assert_eq!(
            bench.send(Method::DELETE, "robot", &format!("/{id}")).await.0,
            StatusCode::ACCEPTED
        );
        assert_eq!(bench.files().await.len(), 1);
        mcp.cancel().await.unwrap();

        let guest = bench.app.mcp("bob").await.unwrap();
        let answer =
            guest.call_tool(tool("kernel.download_export", json!({"id": id}))).await.unwrap();
        assert_eq!(answer.structured_content.unwrap()["code"], "export_not_found");
        let answer =
            guest.call_tool(tool("kernel.delete_export", json!({"id": id}))).await.unwrap();
        assert_eq!(answer.structured_content.unwrap()["code"], "export_not_found");
        assert_eq!(bench.files().await.len(), 1);
        guest.cancel().await.unwrap();

        // Chính người xuất xoá qua MCP: không cần ai duyệt, mất cả lượt lẫn file.
        let owner = bench.app.mcp("ada").await.unwrap();
        let answer =
            owner.call_tool(tool("kernel.delete_export", json!({"id": id}))).await.unwrap();
        assert_eq!(answer.structured_content.unwrap()["data"]["deleted"], id);
        assert_eq!(bench.row(&id).await, None);
        assert_eq!(bench.files().await, Vec::<String>::new());
        owner.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Không có nơi lưu file: từ chối ngay, không xếp lượt nào.
#[tokio::test]
async fn khong_co_noi_luu_file_thi_tu_choi() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .module(Lab(AfterFirst::default()))
            .user("ada", ADA, &["lab.read"])
            .publish_users()
            .build()
            .await
            .unwrap();
        let answer = app
            .post(BASE)
            .token("ada")
            .json(json!({"exporter": "lab.items"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::SERVICE_UNAVAILABLE, "{}", answer.text());
        assert_eq!(answer.json()["code"], "kernel.export_storage_unavailable");
    })
    .await
    .unwrap();
}
