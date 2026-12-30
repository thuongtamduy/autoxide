//! Lần xoá hẳn mất khách (khách được mở lại) ở từng khe cố định: lúc đang xoá dòng, ngay sau commit đó, lúc đang xoá file, lúc sắp
//! huỷ khoá, lúc sắp ghi bia mộ. Mỗi bước sau đó phải tự hỏi lại, không bước nào dựa vào lần hỏi trước. Khe do trigger của database
//! và kho file của test tạo ra, không theo đồng hồ. Chạy trên cả SQLite và Postgres.

use std::sync::{Arc, Mutex};

use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::migration::{Plan, Table, schema};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::security::{DataKeys, TenantKeyState};
use autoxide_kernel::unstable::storage::{Storage, StoredFile};
use autoxide_kernel::unstable::tenancy::{TenantAdmin, TenantChanges, TenantExports};
use autoxide_testkit::{MemoryStorage, TestApp, TestAppBuilder, TestDatabase};
use sea_orm::{ConnectionTrait as _, DbBackend};
use uuid::Uuid;

/// Khách được mở lại: bên xoá không còn giữ nó.
const REOPEN: &str = "UPDATE kernel_tenants SET status = 'active', lease_holder = NULL, lease_until = NULL WHERE slug = 'a'";

struct Rack;

impl Module for Rack {
    fn manifest(&self) -> Manifest {
        Manifest::new("rack", "").migrations(|| {
            vec![autoxide_testkit::migration(
                "m0001_create_items",
                |plan: &mut Plan| {
                    plan.create_table(
                        Table::new("rack_items")
                            .column(schema::pk_uuid("id"))
                            .column(schema::uuid("tenant_id")),
                    );
                },
                |plan: &mut Plan| {
                    plan.drop_table("rack_items");
                },
            )]
        })
    }

    fn start(&mut self, _: &mut StartContext<'_>) -> Result<(), Error> {
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum At {
    Listing,
    Deleting,
}

/// Kho file mở lại khách đúng một lần: khi được hỏi danh sách file, hay khi đang xoá file đầu tiên.
#[derive(Default)]
struct Files {
    inner: MemoryStorage,
    reopen: Mutex<Option<(At, Database)>>,
}

impl Files {
    async fn reach(&self, at: At) {
        let found = self.reopen.lock().unwrap().take_if(|(when, _)| *when == at);
        if let Some((_, database)) = found {
            run(&database, REOPEN).await;
        }
    }
}

#[async_trait::async_trait]
impl Storage for Files {
    async fn put(&self, key: &str, content: ByteStream) -> Result<u64, Error> {
        self.inner.put(key, content).await
    }

    async fn get(&self, key: &str) -> Result<Option<StoredFile>, Error> {
        self.inner.get(key).await
    }

    async fn delete(&self, key: &str) -> Result<(), Error> {
        self.reach(At::Deleting).await;
        self.inner.delete(key).await
    }

    async fn keys(&self) -> Result<Vec<String>, Error> {
        self.inner.keys().await
    }

    async fn keys_with_prefix(&self, prefix: &str) -> Result<Vec<String>, Error> {
        self.reach(At::Listing).await;
        self.inner.keys_with_prefix(prefix).await
    }
}

async fn run(database: &Database, text: &str) {
    database.write().execute_unprepared(text).await.unwrap();
}

/// Trigger trên `table` chạy [`REOPEN`] sau mỗi dòng bị `event` khi `when` đúng. Hai database viết khác nhau.
async fn reopen_after(database: &Database, table: &str, event: &str, when: &str) {
    if database.write().get_database_backend() == DbBackend::Postgres {
        run(
            database,
            &format!(
                "CREATE FUNCTION reopen() RETURNS trigger LANGUAGE plpgsql AS \
                 $$ BEGIN IF {when} THEN {REOPEN}; END IF; RETURN NULL; END $$"
            ),
        )
        .await;
        let trigger = format!(
            "CREATE TRIGGER reopen AFTER {event} ON {table} FOR EACH ROW EXECUTE FUNCTION reopen()"
        );
        run(database, &trigger).await;
    } else {
        let trigger = format!(
            "CREATE TRIGGER reopen AFTER {event} ON {table} WHEN {when} BEGIN {REOPEN}; END"
        );
        run(database, &trigger).await;
    }
}

async fn count(database: &Database, table: &str, tenant: TenantId) -> i64 {
    let read = autoxide_testkit::all_tenants(database).read_latest();
    let rows: Vec<(i64,)> = read
        .sql(&format!("SELECT COUNT(*) FROM {table} WHERE tenant_id = :t"))
        .bind("t", tenant.as_uuid())
        .all()
        .await
        .unwrap();
    rows[0].0
}

async fn status(app: &TestApp) -> String {
    let read = autoxide_testkit::all_tenants(app.database()).read_latest();
    let sql = "SELECT status FROM kernel_tenants WHERE slug = 'a'";
    let rows: Vec<(String,)> = read.sql(sql).all().await.unwrap();
    rows[0].0.clone()
}

/// Khách `a` đã tạm khoá, có một dòng, một lượt xuất và hai file.
async fn suspended(builder: TestAppBuilder<'_>, files: &Arc<Files>) -> (TestApp, TenantContext) {
    let app = builder
        .provide::<dyn Storage>(files.clone())
        .module(Rack)
        .tenant("a")
        .build()
        .await
        .unwrap();
    while app.run_jobs().await.unwrap() + app.deliver_events().await.unwrap() > 0 {}
    let a = app.tenant("a").await.unwrap();
    let write = autoxide_testkit::all_tenants(a.database()).begin_write().await.unwrap();
    write
        .sql("INSERT INTO rack_items (id, tenant_id) VALUES (:id, :t)")
        .bind("id", Uuid::now_v7())
        .bind("t", a.id().as_uuid())
        .execute()
        .await
        .unwrap();
    write.commit().await.unwrap();
    let exports = app.api::<TenantExports>().unwrap();
    exports.request(Actor::system(), a.id(), "manual").await.unwrap();
    for name in ["cup", "kettle"] {
        let content = bytes::Bytes::from_static(b"photo");
        let content = Box::pin(futures_util::stream::iter([Ok(content)]));
        files.inner.put(&format!("tenants/{}/{name}.jpg", a.id()), content).await.unwrap();
    }
    let mut change = TenantChanges::default();
    change.status = Some("suspended".to_owned());
    let admin = app.api::<TenantAdmin>().unwrap();
    admin.update(Actor::system(), a.id().as_uuid(), change, None).await.unwrap();
    (app, a)
}

/// Xoá khách `a`: phải bị từ chối vì khách đã được mở lại, và khách vẫn mở.
async fn refused(app: &TestApp) {
    let admin = app.api::<TenantAdmin>().unwrap();
    let error = admin.erase(Actor::system(), "a", "Closed.").await.unwrap_err();
    assert_eq!(error.code(), "tenant_not_suspended", "{error}");
}

async fn files_left(files: &Files, tenant: TenantId) -> usize {
    files.inner.keys_with_prefix(&format!("tenants/{tenant}/")).await.unwrap().len()
}

// Mất khách trong lúc đang xoá dòng: lần kiểm ngay trước commit từ chối, mọi dòng còn nguyên.
#[tokio::test]
async fn a_tenant_lost_while_its_rows_are_deleted_keeps_them() {
    TestDatabase::run(async |test| {
        let files = Arc::new(Files::default());
        let (app, a) = suspended(TestApp::builder(test), &files).await;
        reopen_after(app.database(), "rack_items", "DELETE", "1 = 1").await;
        refused(&app).await;
        assert_eq!(count(a.database(), "rack_items", a.id()).await, 1);
        assert_eq!(count(app.database(), "kernel_tenant_exports", a.id()).await, 1);
        assert_eq!(files_left(&files, a.id()).await, 2);
    })
    .await
    .unwrap();
}

// Mất khách ngay sau lần kiểm trước commit của các dòng: lượt xuất và file còn nguyên.
#[tokio::test]
async fn a_tenant_lost_after_its_rows_keeps_its_exports_and_files() {
    TestDatabase::run(async |test| {
        let files = Arc::new(Files::default());
        let (app, a) = suspended(TestApp::builder(test), &files).await;
        // Lần gia hạn đầu tiên sau khi dòng đã bị xoá chính là lần kiểm trước commit.
        let gone = "NOT EXISTS (SELECT 1 FROM rack_items) AND NEW.lease_holder IS NOT NULL";
        reopen_after(app.database(), "kernel_tenants", "UPDATE", gone).await;
        refused(&app).await;
        assert_eq!(count(a.database(), "rack_items", a.id()).await, 0);
        assert_eq!(count(app.database(), "kernel_tenant_exports", a.id()).await, 1);
        assert_eq!(files_left(&files, a.id()).await, 2);
    })
    .await
    .unwrap();
}

// Mất khách lúc kho file đang liệt kê file: không file nào bị xoá.
#[tokio::test]
async fn a_tenant_lost_before_its_files_keeps_them() {
    TestDatabase::run(async |test| {
        let files = Arc::new(Files::default());
        let (app, a) = suspended(TestApp::builder(test), &files).await;
        *files.reopen.lock().unwrap() = Some((At::Listing, app.database().clone()));
        refused(&app).await;
        assert!(files.reopen.lock().unwrap().is_none());
        assert_eq!(files_left(&files, a.id()).await, 2);
        assert_eq!(status(&app).await, "active");
    })
    .await
    .unwrap();
}

// Mất khách trong lúc đang xoá file (câu trả lời lần hỏi trước còn mới nên các file sau không hỏi lại): khoá của khách không bị huỷ,
// và khách không bị ghi thành đã xoá — kể cả khi không có kho khoá để dừng sớm hơn.
#[tokio::test]
async fn a_tenant_lost_while_its_files_are_deleted_keeps_its_key_and_stays() {
    for with_keys in [true, false] {
        TestDatabase::run(async |test| {
            let store = std::env::temp_dir().join(format!("keys-{}", Uuid::now_v7()));
            let files = Arc::new(Files::default());
            let mut builder = TestApp::builder(test);
            if with_keys {
                builder = builder
                    .setting("AUTOXIDE_SECRET_KEY", "a-configured-secret-that-is-long-enough-0123")
                    .setting("AUTOXIDE_KEY_STORE", store.to_str().unwrap());
            }
            let (app, a) = suspended(builder, &files).await;
            let version = async || {
                let keys = app.api::<DataKeys>().unwrap();
                keys.provider().await.unwrap().tenant_key_version(a.id()).await.unwrap()
            };
            let before = if with_keys {
                let keys = app.api::<DataKeys>().unwrap();
                let state = keys.tenant_key_state(a.database(), a.id()).await.unwrap();
                assert_eq!(state, TenantKeyState::Ready);
                let version = version().await;
                assert!(version.is_some());
                version
            } else {
                None
            };
            *files.reopen.lock().unwrap() = Some((At::Deleting, app.database().clone()));
            refused(&app).await;
            assert!(files.reopen.lock().unwrap().is_none());
            assert_eq!(files_left(&files, a.id()).await, 0, "both within one answer");
            assert_eq!(status(&app).await, "active");
            if with_keys {
                assert_eq!(version().await, before);
            }
            let _ = std::fs::remove_dir_all(&store);
        })
        .await
        .unwrap();
    }
}
