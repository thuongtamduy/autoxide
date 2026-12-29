//! Xoá hẳn khách khi bên khác chen vào: khách được mở lại, khách con tạo thêm, khoá của khách tạo giữa chừng, kho khoá đang bị
//! giữ. Bên xoá đã mất khách thì không xoá gì nữa. Chạy trên cả SQLite và Postgres.

use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::migration::{Plan, Table, schema};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, TenantId};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::security::{DataKeys, TenantKeyState};
use autoxide_kernel::unstable::storage::Storage;
use autoxide_kernel::unstable::tenancy::{
    BeforeTenantErased, NewTenant, TenantAdmin, TenantChanges,
};
use autoxide_testkit::{MemoryStorage, TestApp, TestAppBuilder, TestDatabase};
use sea_orm::{ConnectionTrait as _, DbBackend, Statement};
use serde_json::{Value, json};
use tokio::sync::Notify;
use uuid::Uuid;

/// Giữ lần xoá lại ở việc của module: sau mọi lần kiểm, trước khi xoá dòng nào.
#[derive(Default)]
struct Pause {
    entered: Notify,
    go: Notify,
}

#[autoxide_kernel::async_trait]
impl BeforeTenantErased for Pause {
    async fn before_erase(&self, _tenant: &TenantContext) -> Result<(), Error> {
        self.entered.notify_one();
        self.go.notified().await;
        Ok(())
    }
}

/// Module có một bảng đồ gắn đơn vị; `Some`: đứng chờ ở [`Pause`] khi khách sắp bị xoá.
struct Shelf(Option<Arc<Pause>>);

impl Module for Shelf {
    fn manifest(&self) -> Manifest {
        Manifest::new("shelf", "").migrations(|| {
            vec![autoxide_testkit::migration(
                "m0001_create_items",
                |plan: &mut Plan| {
                    plan.create_table(
                        Table::new("shelf_items")
                            .column(schema::pk_uuid("id"))
                            .column(schema::uuid("tenant_id"))
                            .column(schema::uuid_null("org_id"))
                            .column(schema::string_len("name", 100)),
                    );
                },
                |plan: &mut Plan| {
                    plan.drop_table("shelf_items");
                },
            )]
        })
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        match &self.0 {
            Some(pause) => context.contribute::<dyn BeforeTenantErased>(pause.clone()),
            None => Ok(()),
        }
    }
}

async fn app(builder: TestAppBuilder<'_>, pause: Option<Arc<Pause>>) -> TestApp {
    builder
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
        .module(Shelf(pause))
        .tenant("a")
        .tenant("b")
        .build()
        .await
        .unwrap()
}

async fn tenant(app: &TestApp, slug: &str) -> TenantContext {
    let id = app.tenant(slug).await.unwrap().id();
    app.registry().invalidate(id);
    app.tenant(slug).await.unwrap()
}

/// Một câu SQL trên database điều khiển (cũng là database `main`).
async fn sql(app: &TestApp, text: &'static str) {
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    write.sql(text).execute().await.unwrap();
    write.commit().await.unwrap();
}

async fn add_item(tenant: &TenantContext, org: Option<Uuid>, name: &str) {
    let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
    write
        .sql("INSERT INTO shelf_items (id, tenant_id, org_id, name) VALUES (:id, :t, :org, :name)")
        .bind("id", Uuid::now_v7())
        .bind("t", tenant.id().as_uuid())
        .bind("org", org)
        .bind("name", name.to_owned())
        .execute()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

async fn items(database: &Database, tenant: TenantId) -> Vec<String> {
    let read = autoxide_testkit::all_tenants(database).read_latest();
    let rows: Vec<(String,)> = read
        .sql("SELECT name FROM shelf_items WHERE tenant_id = :t ORDER BY name")
        .bind("t", tenant.as_uuid())
        .all()
        .await
        .unwrap();
    rows.into_iter().map(|(name,)| name).collect()
}

async fn status(app: &TestApp, slug: &str) -> String {
    let read = autoxide_testkit::all_tenants(app.database()).read_latest();
    let rows: Vec<(String,)> = read
        .sql("SELECT status FROM kernel_tenants WHERE slug = :slug")
        .bind("slug", slug.to_owned())
        .all()
        .await
        .unwrap();
    rows[0].0.clone()
}

async fn change(app: &TestApp, slug: &str, status: &str) -> Result<(), Error> {
    let mut change = TenantChanges::default();
    change.status = Some(status.to_owned());
    let id = tenant(app, slug).await.id().as_uuid();
    let admin = app.api::<TenantAdmin>().unwrap();
    admin.update(Actor::system(), id, change, None).await.map(|_| ())
}

/// Giao hết event, chạy hết job tới hạn.
async fn settle(app: &TestApp) {
    while app.run_jobs().await.unwrap() + app.deliver_events().await.unwrap() > 0 {}
}

async fn create(app: &TestApp, new: NewTenant) -> Uuid {
    app.api::<TenantAdmin>().unwrap().create(Actor::system(), new).await.unwrap().id
}

/// Chạy `step` tới khi nó dừng chờ lần thứ `times`; `true` nếu nó xong trước đó.
async fn stall<F: Future>(mut step: Pin<&mut F>, mut times: usize) -> bool {
    std::future::poll_fn(|context| {
        if times == 0 {
            return std::task::Poll::Ready(false);
        }
        times -= 1;
        step.as_mut().poll(context).map(|_| true)
    })
    .await
}

/// Chạy `other` trong lúc một bên bị treo; `None` khi nó phải chờ đúng thứ bên bị treo đang giữ (không có gì để thử).
async fn unless_blocked<T>(app: &TestApp, other: impl Future<Output = T>) -> Option<T> {
    let control = app.database().write();
    if control.get_database_backend() != DbBackend::Postgres {
        // Kết nối ghi duy nhất mà bên bị treo giữ thì còn giữ mãi. Chờ một chút: kết nối vừa dùng xong được trả về ở một task khác.
        let acquire = control.get_sqlite_connection_pool().acquire();
        let free = tokio::time::timeout(Duration::from_millis(200), acquire).await.is_ok();
        return if free { Some(other.await) } else { None };
    }
    let blocked = async {
        let mut seen = 0;
        while seen < 3 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let waiting = "SELECT COUNT(*) AS n FROM pg_stat_activity waiter \
                           WHERE datname = current_database() AND pid <> pg_backend_pid() AND EXISTS \
                             (SELECT 1 FROM pg_stat_activity holder \
                              WHERE holder.pid = ANY(pg_blocking_pids(waiter.pid)) \
                                AND holder.state = 'idle in transaction')";
            let statement = Statement::from_string(DbBackend::Postgres, waiting);
            let row = control.query_one_raw(statement).await.unwrap().unwrap();
            seen = if row.try_get::<i64>("", "n").unwrap() > 0 { seen + 1 } else { 0 };
        }
    };
    tokio::select! {
        done = other => Some(done),
        () = blocked => None,
    }
}

/// Thư mục kho khoá của một bài, tự xoá.
struct KeyStore(std::path::PathBuf);

impl KeyStore {
    fn new() -> Self {
        KeyStore(std::env::temp_dir().join(format!("keys-{}", Uuid::now_v7())))
    }

    fn of<'t>(&self, test: &'t TestDatabase) -> TestAppBuilder<'t> {
        TestApp::builder(test)
            .setting("AUTOXIDE_SECRET_KEY", "a-configured-secret-that-is-long-enough-0123")
            .setting("AUTOXIDE_KEY_STORE", self.0.to_str().unwrap())
    }
}

impl Drop for KeyStore {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Khách đang bị xoá thì chưa mở lại được. Lần xoá đã treo quá hạn thì mở lại được, và nó mất khách: khách lại bị tạm khoá
/// sau đó cũng không bị xoá tiếp.
#[tokio::test]
async fn a_tenant_reopened_during_its_erasure_is_not_erased_later() {
    for stalled in [false, true] {
        TestDatabase::run(async |test| {
            let pause = Arc::new(Pause::default());
            let app = app(TestApp::builder(test), Some(pause.clone())).await;
            settle(&app).await;
            let a = tenant(&app, "a").await;
            add_item(&a, None, "cup").await;
            change(&app, "a", "suspended").await.unwrap();
            let meanwhile = async {
                pause.entered.notified().await;
                if stalled {
                    sql(&app, "UPDATE kernel_tenants SET lease_until = 0").await;
                    change(&app, "a", "active").await.unwrap();
                    change(&app, "a", "suspended").await.unwrap();
                } else {
                    let refused = change(&app, "a", "active").await.unwrap_err();
                    assert_eq!(refused.code(), "tenant_provisioning_busy");
                }
                pause.go.notify_one();
            };
            let admin = app.api::<TenantAdmin>().unwrap();
            let erase = admin.erase(Actor::system(), "a", "Closed.");
            let (erased, ()) = tokio::join!(erase, meanwhile);
            assert_eq!(erased.is_err(), stalled, "{erased:?}");
            assert_eq!(items(a.database(), a.id()).await.len(), usize::from(stalled));
        })
        .await
        .unwrap();
    }
}

/// Lần xoá treo ở một chỗ bất kỳ, khách được mở lại và dùng tiếp, rồi nó tỉnh lại: dòng, file và khoá có từ lúc mở lại còn
/// nguyên.
#[tokio::test]
async fn an_erasure_that_lost_its_tenant_deletes_nothing_more() {
    // Số vòng khách mở lại được đúng lúc lần xoá đang treo (có vòng nó treo khi đang giữ khoá ghi, có vòng nó đã xong).
    let tried = AtomicUsize::new(0);
    for at in (1..=12).chain((14..=80).step_by(6)) {
        TestDatabase::run(async |test| {
            let store = KeyStore::new();
            let files = Arc::new(MemoryStorage::default());
            let builder = store.of(test).provide::<dyn Storage>(files.clone());
            let app = app(builder, None).await;
            settle(&app).await;
            let a = tenant(&app, "a").await;
            add_item(&a, None, "before").await;
            let prefix = format!("tenants/{}/", a.id());
            put(&*files, &format!("{prefix}before.jpg")).await;
            change(&app, "a", "suspended").await.unwrap();
            let admin = app.api::<TenantAdmin>().unwrap();
            let mut erase = Box::pin(admin.erase(Actor::system(), "a", "Closed."));
            if stall(erase.as_mut(), at).await {
                return;
            }
            let keys = app.api::<DataKeys>().unwrap();
            let reopened = async {
                // Đồng hồ của máy chủ KHÔNG chạy theo (máy ảo bị tạm dừng): lần xoá không tự biết mình đã treo.
                sql(&app, "UPDATE kernel_tenants SET lease_until = 0").await;
                change(&app, "a", "active").await.ok()?;
                add_item(&a, None, "after").await;
                put(&*files, &format!("{prefix}after.jpg")).await;
                keys.tenant_key_state(a.database(), a.id()).await.ok()
            };
            let Some(Some(key)) = unless_blocked(&app, reopened).await else { return };
            erase.await.unwrap_err();
            assert_eq!(status(&app, "a").await, "active", "{at}");
            let left = items(a.database(), a.id()).await;
            assert!(left.contains(&"after".to_owned()), "{at}: {left:?}");
            let kept = files.keys_with_prefix(&prefix).await.unwrap();
            assert!(kept.iter().any(|key| key.ends_with("after.jpg")), "{at}: {kept:?}");
            assert_eq!(keys.tenant_key_state(a.database(), a.id()).await.unwrap(), key, "{at}");
            tried.fetch_add(1, Ordering::SeqCst);
        })
        .await
        .unwrap();
    }
    assert!(tried.into_inner() > 0, "the tenant was never reopened while the erasure stood still");
}

async fn put(store: &dyn Storage, key: &str) {
    let content = bytes::Bytes::from_static(b"photo");
    store.put(key, Box::pin(futures_util::stream::iter([Ok(content)]))).await.unwrap();
}

/// Kho khoá đang bị một tiến trình khác giữ thì lần xoá báo lỗi, và lệnh huỷ khoá của nó không chạy muộn: khách mở lại rồi kho
/// được nhả, khoá của khách còn nguyên. (Chờ thật chừng 10 giây: hạn chờ khoá của kho.)
#[tokio::test]
async fn an_erasure_that_found_the_key_store_locked_destroys_no_key_later() {
    TestDatabase::run(async |test| {
        let store = KeyStore::new();
        let app = app(store.of(test), None).await;
        settle(&app).await;
        let a = tenant(&app, "a").await;
        let keys = app.api::<DataKeys>().unwrap();
        keys.init_tenant(a.database(), a.id()).await.unwrap();
        change(&app, "a", "suspended").await.unwrap();

        let lock = std::fs::File::create(store.0.join(".lock")).unwrap();
        lock.lock().unwrap();
        let admin = app.api::<TenantAdmin>().unwrap();
        admin.erase(Actor::system(), "a", "Closed.").await.unwrap_err();
        sql(&app, "UPDATE kernel_tenants SET lease_until = 0").await;
        change(&app, "a", "active").await.unwrap();
        drop(lock);
        // Lệnh huỷ còn chờ thì thử lại khoá của kho mỗi 20 ms: để nó kịp chạy. (Máy chậm hơn thì bài chỉ bớt nhạy, không đỏ.)
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(status(&app, "a").await, "active");
        let provider = keys.provider().await.unwrap();
        assert!(provider.tenant_key_version(a.id()).await.unwrap().is_some());
    })
    .await
    .unwrap();
}

/// `keys init` không tạo khoá cho khách đang bị xoá hẳn: khoá ghi vào giữa lúc xoá sẽ bị huỷ mà dòng của nó còn lại.
#[tokio::test]
async fn no_key_is_created_for_a_tenant_being_erased() {
    TestDatabase::run(async |test| {
        let (store, pause) = (KeyStore::new(), Arc::new(Pause::default()));
        let app = app(store.of(test), Some(pause.clone())).await;
        settle(&app).await;
        let a = tenant(&app, "a").await;
        // Khách có từ trước khi cấu hình kho khoá: chưa có khoá.
        sql(&app, "DELETE FROM kernel_tenant_keys").await;
        change(&app, "a", "suspended").await.unwrap();
        let admin = app.api::<TenantAdmin>().unwrap();
        let meanwhile = async {
            pause.entered.notified().await;
            let refused = admin.init_key(a.id()).await.unwrap_err();
            pause.go.notify_one();
            refused
        };
        let (erased, refused) =
            tokio::join!(admin.erase(Actor::system(), "a", "Closed."), meanwhile);
        erased.unwrap();
        assert_eq!(refused.code(), "tenant_provisioning_busy");
        let read = autoxide_testkit::all_tenants(a.database()).read_latest();
        let left: Vec<(Uuid,)> = read
            .sql("SELECT tenant_id FROM kernel_tenant_keys WHERE tenant_id = :t")
            .bind("t", a.id().as_uuid())
            .all()
            .await
            .unwrap();
        assert!(left.is_empty());
        // Khách khác thì tạo được, và trả lại khách ngay.
        let b = tenant(&app, "b").await;
        for _ in 0..2 {
            admin.init_key(b.id()).await.unwrap();
        }
        let keys = app.api::<DataKeys>().unwrap();
        let key = keys.tenant_key_state(b.database(), b.id()).await.unwrap();
        assert_eq!(key, TenantKeyState::Ready);
        change(&app, "b", "suspended").await.unwrap();
        change(&app, "b", "active").await.unwrap();
    })
    .await
    .unwrap();
}

/// Khách còn khách con thì chưa xoá hẳn được, kể cả khi khách con tạo cùng lúc; xoá khách con trước thì được.
#[tokio::test]
async fn no_tenant_is_left_below_an_erased_one() {
    for ahead in [0, 2, 4, 8, 16, 32, 64] {
        TestDatabase::run(async |test| {
            let app = app(TestApp::builder(test), None).await;
            let admin = app.api::<TenantAdmin>().unwrap();
            let above = create(&app, NewTenant::new("above", "A")).await;
            settle(&app).await;
            change(&app, "above", "suspended").await.unwrap();
            let new = NewTenant::new("child", "C").parent_id(Some(above));
            let mut creating = Box::pin(admin.create(Actor::system(), new));
            let erase = || admin.erase(Actor::system(), "above", "Closed.");
            let (created, erased) = if stall(creating.as_mut(), ahead).await {
                (Ok(()), erase().await.map(|_| ()))
            } else {
                let (created, erased) = tokio::join!(&mut creating, erase());
                (created.map(|_| ()), erased.map(|_| ()))
            };
            drop(creating);
            match (created, erased) {
                (Ok(()), Err(error)) => {
                    assert_eq!(error.code(), "tenant_has_children");
                    change(&app, "child", "suspended").await.unwrap();
                    admin.erase(Actor::system(), "child", "Closed.").await.unwrap();
                    erase().await.unwrap();
                }
                (Err(error), Ok(())) => assert!(
                    ["tenant_parent_unavailable", "tenant_provisioning_busy"]
                        .contains(&error.code()),
                    "{error:?}"
                ),
                both => panic!("{ahead}: {both:?}"),
            }
        })
        .await
        .unwrap();
    }
}

/// Khách dựng dở của bản cũ còn khách con: lần xoá bị từ chối và không đổi gì, khách không thành `abandoned`.
#[tokio::test]
async fn a_refused_erasure_leaves_an_unfinished_parent_as_it_was() {
    TestDatabase::run(async |test| {
        let app = app(TestApp::builder(test), None).await;
        let above = create(&app, NewTenant::new("above", "A")).await;
        create(&app, NewTenant::new("child", "C").parent_id(Some(above))).await;
        settle(&app).await;
        sql(&app, "UPDATE kernel_tenants SET status = 'provisioning' WHERE slug = 'above'").await;
        let admin = app.api::<TenantAdmin>().unwrap();
        let refused = admin.erase(Actor::system(), "above", "Closed.").await.unwrap_err();
        assert_eq!(refused.code(), "tenant_has_children");
        assert_eq!(status(&app, "above").await, "provisioning");
    })
    .await
    .unwrap();
}

/// Gắn lại bản ghi lạc cây (`attach_stray_units`): đổi đúng dòng ngoài cây, ghi MỘT event vận hành cùng transaction với thay
/// đổi, và từ chối khi khách đang được dựng — không đổi dòng nào, không ghi event.
#[tokio::test]
async fn stray_units_are_attached_with_one_event_and_only_to_a_ready_tenant() {
    TestDatabase::run(async |test| {
        let app = app(TestApp::builder(test), None).await;
        let a = tenant(&app, "a").await;
        let south = OrgId::from_uuid(Uuid::now_v7());
        let write = autoxide_testkit::all_tenants(a.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, a.id()).await.unwrap();
        OrgTree::insert(&write, a.id(), south, root, 8).await.unwrap();
        write.commit().await.unwrap();
        add_item(&a, Some(south.as_uuid()), "kettle").await;
        add_item(&a, None, "whole").await;
        add_item(&a, Some(Uuid::now_v7()), "cup").await;
        let admin = app.api::<TenantAdmin>().unwrap();
        let stray = admin.stray_units(a.id()).await.unwrap();
        assert_eq!(stray.len(), 1, "{stray:?}");
        let tables = ["shelf_items".to_owned()];
        let events = async || {
            let read = autoxide_testkit::all_tenants(a.database()).read_latest();
            let sql = "SELECT payload FROM kernel_events \
                       WHERE tenant_id = :t AND name = 'kernel.stray_units_attached'";
            let rows: Vec<(String,)> =
                read.sql(sql).bind("t", a.id().as_uuid()).all().await.unwrap();
            rows
        };

        sql(&app, "UPDATE kernel_tenants SET status = 'provisioning' WHERE slug = 'a'").await;
        let error = admin.attach_stray_units(a.id(), south, &tables).await.unwrap_err();
        assert_eq!(error.code(), "tenant_maintenance");
        assert_eq!(admin.stray_units(a.id()).await.unwrap().len(), 1);
        assert!(events().await.is_empty());

        sql(&app, "UPDATE kernel_tenants SET status = 'active' WHERE slug = 'a'").await;
        let attached = admin.attach_stray_units(a.id(), south, &tables).await.unwrap();
        assert_eq!(attached.len(), 1);
        assert!(admin.stray_units(a.id()).await.unwrap().is_empty());
        let recorded = events().await;
        assert_eq!(recorded.len(), 1, "{recorded:?}");
        let payload: Value = serde_json::from_str(&recorded[0].0).unwrap();
        assert_eq!(payload["table"], "shelf_items", "{payload}");
        assert_eq!(payload["org_id"], json!(south.as_uuid()), "{payload}");
        assert_eq!(payload["rows"], 1, "{payload}");
    })
    .await
    .unwrap();
}
