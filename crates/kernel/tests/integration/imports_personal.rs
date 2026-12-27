//! Lượt nhập là dữ liệu của người tạo: có trong bản xuất dữ liệu cá nhân, và xoá tài khoản thì xoá lượt cùng lỗi và file còn
//! giữ — kể cả khi một lô đang chạy hay file đang tải lên. Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Record, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Event, EventInfo, Outbox};
use autoxide_kernel::imports::{
    ColumnKind, ImportBatch, ImportColumn, ImportContext, ImportHandler, ImportRow, Importer,
};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::USER_DELETED;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::event::Dispatcher;
use autoxide_kernel::unstable::imports::{UploadedFile, UploadedFiles};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

const LAB_WRITE: Permission = Permission::new("lab.write", "Add items.");

const COLUMNS: [ImportColumn; 2] = [
    ImportColumn::text("name", "Name of the item.").required().max_length(100),
    ImportColumn::new("qty", ColumnKind::Integer, "How many."),
];

const LAB_ITEMS: Importer = Importer::new("lab.items", "Items, one per row.", LAB_WRITE, &COLUMNS);

const ADA: u128 = 2;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_t_import_own_items", scope = tenant)]
struct Item {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    name: String,
}

type Hook = Pin<Box<dyn Future<Output = ()> + Send>>;
/// Việc chạy một lần: ngay sau lô đầu tiên đã commit, hay giữa hai khối của file đang tải lên.
type Once = Arc<Mutex<Option<Hook>>>;

async fn fire(hook: &Once) {
    let action = hook.lock().unwrap().take();
    if let Some(action) = action {
        action.await;
    }
}

struct LabImport(Once);

#[async_trait::async_trait]
impl ImportHandler for LabImport {
    type Row = Item;

    async fn check(&self, context: &ImportContext, row: &ImportRow) -> Result<Item, Error> {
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
        if committed {
            fire(&self.0).await;
        }
        Ok(())
    }
}

struct Lab(Once);

impl Module for Lab {
    fn manifest(&self) -> Manifest {
        Manifest::new("lab", "").permissions([LAB_WRITE]).importers([LAB_ITEMS])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.import_handler(&LAB_ITEMS, Arc::new(LabImport(self.0.clone())))
    }
}

/// File đã tải lên: ba phần lớn, việc chờ (`Once`) chạy ngay trước phần thứ `at` (0: chưa phần nào tới, lượt chưa có trong
/// database; 2: khối đầu đã được giữ).
struct Uploads(Once, Arc<AtomicUsize>);

#[async_trait::async_trait]
impl UploadedFiles for Uploads {
    async fn open_upload(
        &self,
        _: &TenantContext,
        _: &Principal,
        _: Uuid,
    ) -> Result<UploadedFile, Error> {
        let line = |n: usize| format!("item-{n:05}-{}\n", "x".repeat(80));
        let half = |from: usize| (from..from + 8000).map(line).collect::<String>();
        let parts = [format!("name\n{}", half(0)), half(8000), half(16000)];
        let size = parts.iter().map(String::len).sum::<usize>() as u64;
        let (hook, at) = (self.0.clone(), self.1.load(Ordering::SeqCst));
        let content =
            futures_util::stream::unfold((parts.into_iter(), 0), move |(mut parts, n)| {
                let hook = hook.clone();
                async move {
                    let part = parts.next()?;
                    if n == at {
                        fire(&hook).await;
                    }
                    Some((Ok(bytes::Bytes::from(part)), (parts, n + 1)))
                }
            });
        Ok(UploadedFile::new("items.csv", size, Box::pin(content)))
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

struct Bench {
    app: TestApp,
    after: Once,
    during_upload: Once,
    /// Phần của file mà `during_upload` chạy ngay trước nó.
    upload_part: Arc<AtomicUsize>,
    deletion: Deletion,
}

/// Mọi thứ cần để xoá tài khoản của Ada từ bất kỳ đâu (test, giữa lô, giữa lúc tải lên).
#[derive(Clone)]
struct Deletion {
    tenant: TenantContext,
    outbox: Outbox,
    dispatcher: Arc<Dispatcher>,
}

impl Deletion {
    async fn run(self) {
        let write = self.tenant.db().begin_write().await.unwrap();
        let event = UserDeleted { before: json!({"id": Uuid::from_u128(ADA)}) };
        self.outbox.record(&write, &self.tenant, Actor::system(), None, &event).await.unwrap();
        write.commit().await.unwrap();
        self.dispatcher.run_once().await.unwrap();
    }
}

const BASE: &str = "/api/v1/kernel/imports";
/// Lỗi hay khối không còn lượt của nó.
const STRAY: &str = "SELECT (SELECT COUNT(*) FROM kernel_import_errors WHERE import_id NOT IN (SELECT id FROM \
                     kernel_imports)) + (SELECT COUNT(*) FROM kernel_import_chunks WHERE import_id NOT IN (SELECT id \
                     FROM kernel_imports))";

async fn bench(test: &TestDatabase) -> Bench {
    let (after, during_upload) = (Once::default(), Once::default());
    let upload_part = Arc::new(AtomicUsize::new(2));
    let accounts = Accounts::default();
    let slot = accounts.0.clone();
    let app = TestApp::builder(test)
        .module(Lab(after.clone()))
        .module(accounts)
        .provide::<dyn UploadedFiles>(Arc::new(Uploads(during_upload.clone(), upload_part.clone())))
        .tenant("acme")
        .user_in("acme", "ada", ADA, &["lab.write"])
        .user_in("acme", "bob", 3, &["lab.write"])
        .publish_users()
        .build()
        .await
        .unwrap();
    autoxide_testkit::register_tenant_tables(&["kernel_t_import_own_items"]);
    execute(
        app.database(),
        "CREATE TABLE kernel_t_import_own_items (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, name varchar(100) NOT NULL)",
    )
    .await;
    let deletion = Deletion {
        tenant: app.tenant("acme").await.unwrap(),
        outbox: slot.lock().unwrap().clone().unwrap(),
        dispatcher: Arc::new(app.modules().dispatcher().unwrap()),
    };
    Bench { app, after, during_upload, upload_part, deletion }
}

async fn execute(database: &Database, sql: &str) {
    let all = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
    all.sql(sql).execute().await.unwrap();
    all.commit().await.unwrap();
}

impl Bench {
    async fn create(&self, token: &str, csv: String) -> String {
        let answer = self
            .app
            .request(Method::POST, &format!("{BASE}?importer=lab.items&name=items.csv"))
            .token(token)
            .header("content-type", "text/csv")
            .bytes(csv)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
        answer.json()["data"]["id"].as_str().unwrap().to_owned()
    }

    async fn drain(&self) {
        for _ in 0..30 {
            if self.app.run_jobs().await.unwrap() == 0 {
                return;
            }
        }
        panic!("jobs keep running");
    }

    async fn count(&self, sql: &str) -> i64 {
        let all = autoxide_testkit::all_tenants(self.app.database());
        let rows: Vec<(i64,)> = all.read_latest().sql(sql).all().await.unwrap();
        rows[0].0
    }

    async fn of(&self, table: &str) -> i64 {
        self.count(&format!("SELECT COUNT(*) FROM {table}")).await
    }
}

fn numbered(rows: usize) -> String {
    (0..rows).fold("name\n".to_owned(), |csv, n| csv + &format!("item-{n:05}\n"))
}

#[tokio::test]
async fn ban_xuat_liet_ke_va_xoa_tai_khoan_xoa_het_luot_loi_file() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        // Một lượt xong có lỗi dòng, một lượt của người khác, một lượt còn giữ file (job chưa chạy).
        let failed = "name,qty\none,many\ntwo,2\n".to_owned();
        bench.create("ada", failed.clone()).await;
        let kept = bench.create("bob", failed).await;
        bench.drain().await;
        let waiting = bench.create("ada", numbered(3)).await;
        assert_eq!((bench.of("kernel_imports").await, bench.of("kernel_import_errors").await), (3, 2));
        assert_eq!(bench.of("kernel_import_chunks").await, 1);

        let tenant = &bench.deletion.tenant;
        let part = bench.app.modules().personal_data().export(tenant, Uuid::from_u128(ADA)).await.unwrap();
        let imports = part["kernel"]["imports"].as_array().unwrap();
        assert_eq!(imports.len(), 2, "{part:?}");
        assert_eq!((&imports[0]["file_name"], &imports[0]["rows_failed"]), (&json!("items.csv"), &json!(1)));
        assert_eq!((&imports[1]["id"], &imports[1]["status"]), (&json!(waiting), &json!("queued")));
        for other in ["exports", "approval_requests", "user_flags"] {
            assert!(part["kernel"][other].is_array(), "{other}: {part:?}");
        }

        let everyone = [Uuid::from_u128(ADA), Uuid::from_u128(3)];
        assert_eq!(bench.app.people_with_data(tenant).await.unwrap(), everyone);
        // Giao hai lần: lần sau không còn gì để xoá.
        for _ in 0..2 {
            bench.deletion.clone().run().await;
            assert_eq!(bench.app.people_with_data(tenant).await.unwrap(), [Uuid::from_u128(3)]);
            let left = "SELECT COUNT(*) FROM kernel_imports WHERE created_by <> (SELECT created_by FROM \
                        kernel_imports ORDER BY id LIMIT 1)";
            assert_eq!((bench.of("kernel_imports").await, bench.count(left).await), (1, 0));
            assert_eq!(bench.of("kernel_import_errors").await, 1);
            assert_eq!(bench.of("kernel_import_chunks").await, 0);
        }
        let answer = bench.app.get(&format!("{BASE}/{kept}")).token("bob").send().await.unwrap();
        assert_eq!(answer.json()["data"]["status"], "succeeded", "{}", answer.text());
        // Job của lượt đã xoá không còn gì để làm: không ghi dòng nào (hai dòng `two` là của hai lượt đã xong).
        bench.drain().await;
        assert_eq!(bench.of("kernel_t_import_own_items").await, 2);
    })
    .await
    .unwrap();
}

/// Tài khoản bị xoá giữa hai lô: lô kế không ghi gì, không event kết thúc, không để lại lỗi hay khối mồ côi.
#[tokio::test]
async fn xoa_giua_hai_lo_thi_lo_ke_khong_ghi() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        *bench.after.lock().unwrap() = Some(Box::pin(bench.deletion.clone().run()));
        bench.create("ada", numbered(480)).await;
        bench.drain().await;
        assert_eq!(bench.of("kernel_t_import_own_items").await, 200);
        for table in ["kernel_imports", "kernel_import_errors", "kernel_import_chunks"] {
            assert_eq!(bench.of(table).await, 0, "{table}");
        }
        let finished = "SELECT COUNT(*) FROM kernel_events WHERE name = 'kernel.import_finished'";
        assert_eq!(bench.count(finished).await, 0);
        let dead = "SELECT COUNT(*) FROM kernel_jobs WHERE kind = 'kernel.run_import' AND completed_at IS NULL";
        assert_eq!(bench.count(dead).await, 0, "the job ends, it does not retry");
    })
    .await
    .unwrap();
}

/// Xoá tài khoản cùng lúc với lô đang ghi (có lỗi dòng), lặp để hai bên chen nhau: dòng của module chỉ có trọn lô, và không
/// bao giờ còn lượt, lỗi hay khối nào.
#[tokio::test]
async fn xoa_cung_luc_voi_lo_dang_chay() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        // Mỗi lô 200 dòng có một dòng sai kiểu `qty`.
        let mut csv = "name,qty\n".to_owned();
        for n in 0..800 {
            csv.push_str(&format!("item-{n:05},{}\n", if n % 200 == 7 { "many" } else { "1" }));
        }
        for round in 0..6u64 {
            let id = bench.create("ada", csv.clone()).await;
            let deletion = async {
                tokio::time::sleep(std::time::Duration::from_millis(round * 15)).await;
                bench.deletion.clone().run().await;
            };
            tokio::join!(bench.drain(), deletion);
            bench.drain().await;
            assert_eq!(bench.of("kernel_imports").await, 0, "round {round}, import {id}");
            assert_eq!(bench.count(STRAY).await, 0, "round {round}");
            assert_eq!(bench.of("kernel_t_import_own_items").await % 199, 0, "round {round}");
        }
    })
    .await
    .unwrap();
}

/// Tài khoản bị xoá khi file còn đang tải lên: phần tới sau không được giữ lại (khối không có lượt thì không job nào dọn).
#[tokio::test]
async fn xoa_khi_dang_tai_len_thi_khong_giu_them_khoi() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        let path = format!("{BASE}?importer=lab.items&file_id={}", Uuid::now_v7());
        let upload =
            || async { bench.app.request(Method::POST, &path).token("ada").send().await.unwrap() };
        *bench.during_upload.lock().unwrap() = Some(Box::pin(bench.deletion.clone().run()));
        let refused = upload().await;
        assert_eq!(refused.status_code(), StatusCode::CONFLICT, "{}", refused.text());
        assert_eq!(refused.json()["code"], "import_cancelled");
        for table in ["kernel_imports", "kernel_import_chunks"] {
            assert_eq!(bench.of(table).await, 0, "{table}");
        }
        // Cùng file, không ai xoá: vào đủ mọi khối.
        let accepted = upload().await;
        assert_eq!(accepted.status_code(), StatusCode::CREATED, "{}", accepted.text());
        assert!(bench.of("kernel_import_chunks").await > 1);
    })
    .await
    .unwrap();
}

/// Tài khoản bị xoá, event đã xử lý xong, khi máy chủ còn chờ phần đầu của file: lượt tạo sau đó không được giữ lại, vì
/// không event nào tới xoá nó nữa.
#[tokio::test]
async fn xoa_truoc_khi_phan_dau_cua_file_toi_thi_khong_con_luot() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        bench.upload_part.store(0, Ordering::SeqCst);
        let (users, deletion) = (bench.app.users().clone(), bench.deletion.clone());
        *bench.during_upload.lock().unwrap() = Some(Box::pin(async move {
            users.remove("ada");
            deletion.run().await;
        }));
        let path = format!("{BASE}?importer=lab.items&file_id={}", Uuid::now_v7());
        let refused = bench.app.request(Method::POST, &path).token("ada").send().await.unwrap();
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN, "{}", refused.text());
        assert_eq!(refused.json()["code"], "actor_revoked");
        for table in ["kernel_imports", "kernel_import_chunks"] {
            assert_eq!(bench.of(table).await, 0, "{table}");
        }
        let queued = "SELECT COUNT(*) FROM kernel_jobs WHERE kind = 'kernel.run_import'";
        assert_eq!(bench.count(queued).await, 0);
    })
    .await
    .unwrap();
}

/// Event kết thúc lượt nhập nêu người đã bắt đầu (module thông báo báo cho họ), cả khi lượt thất bại.
#[tokio::test]
async fn event_ket_thuc_neu_nguoi_bat_dau() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        bench.create("ada", numbered(1)).await;
        bench.create("bob", "qty\n1\n".to_owned()).await;
        bench.drain().await;
        let all = autoxide_testkit::all_tenants(bench.app.database());
        let sql =
            "SELECT payload FROM kernel_events WHERE name = 'kernel.import_finished' ORDER BY id";
        let payloads: Vec<(String,)> = all.read_latest().sql(sql).all().await.unwrap();
        let mut found: Vec<(Value, Value)> = payloads
            .into_iter()
            .map(|(payload,)| {
                let payload: Value = serde_json::from_str(&payload).unwrap();
                (payload["status"].clone(), payload["requested_by"].clone())
            })
            .collect();
        found.sort_by_key(|(status, _)| status.to_string());
        let person = |id: u128| json!(Uuid::from_u128(id));
        assert_eq!(found, [(json!("failed"), person(3)), (json!("succeeded"), person(ADA))]);
    })
    .await
    .unwrap();
}
