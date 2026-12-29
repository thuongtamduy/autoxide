//! Xoá hẳn khách dở dang của một lượt tách cũ, đúng lúc nhánh đó được tách lại (khách mới mang cùng ID): bên xoá không bao
//! giờ xoá dữ liệu của khách mới. Chạy trên cả SQLite và Postgres.

use super::planned::{set, settle, split, status};
use super::stalled::{postgres, stall, unless_blocked};
use super::*;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::unstable::security::{DataKeys, KeyKind, TenantKeyState};
use autoxide_kernel::unstable::storage::Storage;
use autoxide_kernel::unstable::tenancy::{BeforeTenantErased, TenantAdmin, TenantChanges};
use autoxide_testkit::MemoryStorage;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::sync::Notify;

/// Giữ lần xoá lại ở việc của module: sau mọi lần kiểm, trước khi xoá dòng nào.
#[derive(Default)]
struct Pause {
    entered: Notify,
    go: Notify,
}

struct Pausing(Arc<Pause>);

#[autoxide_kernel::async_trait]
impl BeforeTenantErased for Pausing {
    async fn before_erase(&self, _tenant: &TenantContext) -> Result<(), Error> {
        self.0.entered.notify_one();
        self.0.go.notified().await;
        Ok(())
    }
}

struct Slow(Arc<Pause>);

impl Module for Slow {
    fn manifest(&self) -> Manifest {
        Manifest::new("slow", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn BeforeTenantErased>(Arc::new(Pausing(self.0.clone())))
    }
}

async fn sql(app: &TestApp, text: &'static str) {
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    write.sql(text).execute().await.unwrap();
    write.commit().await.unwrap();
}

/// Lần xoá còn sống thì nhánh chưa tách lại được; lần xoá bị treo quá hạn giữ khách thì tách lại được, và khi tỉnh lại nó
/// không xoá gì.
#[tokio::test]
async fn an_erasure_never_deletes_the_tenant_of_a_later_split() {
    for (stalled, until) in [(false, "done"), (true, "planned"), (true, "verified"), (true, "done")]
    {
        TestDatabase::run(async |test| {
            let pause = Arc::new(Pause::default());
            let builder = TestApp::builder(test).module(Slow(pause.clone()));
            let app = app_built(builder, Shop::default()).await;
            let seeded = seed(&app).await;
            let service = app.api::<TenantRelocations>().unwrap();
            let input = split(seeded.north, "a-north");
            // Khách dở dang mà bản cũ để lại: lượt hỏng, khách mới còn đó.
            service.start(Actor::system(), &input, None, false).await.unwrap();
            sql(&app, "UPDATE kernel_relocations SET state = 'failed'").await;
            settle(&app).await;
            let admin = app.api::<TenantAdmin>().unwrap();
            let erase = admin.erase(Actor::system(), "a-north", "Left over.");
            let meanwhile = async {
                pause.entered.notified().await;
                if stalled {
                    sql(&app, "UPDATE kernel_tenants SET lease_until = 0").await;
                }
                let run = match service.start(Actor::system(), &input, None, false).await {
                    Ok(run) => {
                        while service.get(run.id).await.unwrap().state != until {
                            service.step(run.id, "test").await.unwrap();
                        }
                        Some(run.id)
                    }
                    Err(error) => {
                        assert_eq!(error.code(), "tenancy.relocation_tenant_exists");
                        None
                    }
                };
                pause.go.notify_one();
                run
            };
            let (erased, run) = tokio::join!(erase, meanwhile);
            assert_eq!(run.is_some(), stalled, "{erased:?}");
            let Some(run) = run else {
                erased.unwrap();
                return;
            };
            erased.unwrap_err();
            let done = service.run(run, "test").await.unwrap();
            assert_eq!(done.state, "done", "{:?}", done.error);
            assert_eq!(status(&app, "a-north").await, "active");
            let north = tenant(&app, "a-north").await;
            assert_eq!(count(north.database(), "shop_items", north.id()).await, 2);
        })
        .await
        .unwrap();
    }
}

/// Lượt đang chờ bị huỷ khi khách nguồn của nó đang bị xoá hẳn (dòng có thể đã xoá xong): không ghi event vào đó nữa.
#[tokio::test]
async fn a_run_that_ends_during_the_erasure_of_its_source_writes_nothing_there() {
    for erasing in [false, true] {
        TestDatabase::run(async |test| {
            let app = app(test).await;
            let seeded = seed(&app).await;
            settle(&app).await;
            let service = app.api::<TenantRelocations>().unwrap();
            let input = split(seeded.north, "a-north");
            let run = service.start(Actor::system(), &input, None, false).await.unwrap().id;
            set(&app, "a", "suspended").await;
            settle(&app).await;
            let a = tenant(&app, "a").await;
            let events = count(a.database(), "kernel_events", a.id()).await;
            if erasing {
                // Năm 2100, mili giây.
                let holds = Query::update()
                    .table(Alias::new("kernel_tenants"))
                    .value(Alias::new("lease_holder"), Uuid::now_v7())
                    .value(Alias::new("lease_until"), 4_102_444_800_000_i64)
                    .and_where(Expr::col(Alias::new("slug")).eq("a"))
                    .to_owned();
                app.database().write().execute(&holds).await.unwrap();
            }
            let ended = service.cancel(Actor::system(), run).await.unwrap();
            assert_eq!(ended.state, "failed");
            let now = count(a.database(), "kernel_events", a.id()).await;
            assert_eq!(now - events, i64::from(!erasing));
        })
        .await
        .unwrap();
    }
}

/// Lần xoá treo ở từng câu đầu tiên (đọc khách, bỏ dở khách, nhận giữ khách), nhánh tách lại tới xong, rồi nó tỉnh lại.
#[tokio::test]
async fn an_erasure_that_stalls_as_it_begins_leaves_the_later_tenant_alone() {
    for at in 1..=16 {
        TestDatabase::run(async |test| {
            let app = app(test).await;
            let seeded = seed(&app).await;
            let service = app.api::<TenantRelocations>().unwrap();
            let input = split(seeded.north, "a-north");
            service.start(Actor::system(), &input, None, false).await.unwrap();
            sql(&app, "UPDATE kernel_relocations SET state = 'failed'").await;
            settle(&app).await;
            let spare = tenant(&app, "a-north").await.database().clone();
            let admin = app.api::<TenantAdmin>().unwrap();
            let mut erase = Box::pin(admin.erase(Actor::system(), "a-north", "Left over."));
            if stall(erase.as_mut(), at).await {
                return;
            }
            let again = async {
                let run = service.start(Actor::system(), &input, None, false).await.ok()?.id;
                Some(service.run(run, "test").await.unwrap())
            };
            let Some(Some(done)) = unless_blocked(&app, &[&spare], again).await else { return };
            assert_eq!(done.state, "done", "{:?}", done.error);
            erase.await.unwrap_err();
            assert_eq!(status(&app, "a-north").await, "active");
            let north = tenant(&app, "a-north").await;
            assert_eq!(count(&spare, "shop_items", north.id()).await, 2);
        })
        .await
        .unwrap();
    }
}

/// Thư mục kho khoá của một bài, tự xoá.
struct KeyStore(std::path::PathBuf);

impl Drop for KeyStore {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Lần xoá treo quanh lúc huỷ khoá, nhánh tách lại và có khoá mới: khoá của khách mới còn nguyên.
#[tokio::test]
async fn an_erasure_that_stalls_at_the_key_leaves_the_key_of_the_later_tenant() {
    // Số vòng nhánh tách lại xen vào được. SQLite: kết nối ghi duy nhất có thể chặn mọi vòng.
    let (tried, sqlite) = (AtomicUsize::new(0), AtomicBool::new(false));
    for more in 0..24 {
        TestDatabase::run(async |test| {
            let store = KeyStore(std::env::temp_dir().join(format!("keys-{}", Uuid::now_v7())));
            let files = Arc::new(MemoryStorage::default());
            let builder = TestApp::builder(test)
                .setting("AUTOXIDE_SECRET_KEY", "a-configured-secret-that-is-long-enough-0123")
                .setting("AUTOXIDE_KEY_STORE", store.0.to_str().unwrap())
                .provide::<dyn Storage>(files.clone());
            let app = app_built(builder, Shop::default()).await;
            let seeded = seed(&app).await;
            let service = app.api::<TenantRelocations>().unwrap();
            let input = split(seeded.north, "a-north");
            service.start(Actor::system(), &input, None, false).await.unwrap();
            sql(&app, "UPDATE kernel_relocations SET state = 'failed'").await;
            settle(&app).await;
            let left = tenant(&app, "a-north").await;
            let (spare, north) = (left.database().clone(), left.id());
            let keys = app.api::<DataKeys>().unwrap();
            keys.init_tenant(&spare, north).await.unwrap();
            let prefix = format!("tenants/{}/", north.as_uuid());
            super::purging::put(&*files, &format!("{prefix}1.jpg")).await;
            let admin = app.api::<TenantAdmin>().unwrap();
            let mut erase = Box::pin(admin.erase(Actor::system(), "a-north", "Left over."));
            while !files.keys_with_prefix(&prefix).await.unwrap().is_empty() {
                assert!(!stall(erase.as_mut(), 1).await);
            }
            if stall(erase.as_mut(), more).await {
                return;
            }
            let again = async {
                // Đồng hồ của máy chủ KHÔNG chạy theo (máy ảo bị tạm dừng): nó không tự biết mình đã treo.
                sql(&app, "UPDATE kernel_tenants SET lease_until = 0").await;
                let run = service.start(Actor::system(), &input, None, false).await.ok()?.id;
                assert_eq!(service.run(run, "test").await.unwrap().state, "done");
                keys.init_tenant(&spare, north).await.unwrap();
                Some(())
            };
            sqlite.store(!postgres(&spare), Ordering::SeqCst);
            let Some(Some(())) = unless_blocked(&app, &[&spare], again).await else { return };
            erase.await.unwrap_err();
            assert_eq!(status(&app, "a-north").await, "active");
            let key = keys.tenant_key_state(&spare, north).await.unwrap();
            assert_eq!(key, TenantKeyState::Ready, "{more}");
            tried.fetch_add(1, Ordering::SeqCst);
        })
        .await
        .unwrap();
    }
    assert!(sqlite.into_inner() || tried.into_inner() > 0, "the later split was always blocked");
}

/// Kho khoá đang bị một tiến trình khác giữ thì lần xoá báo lỗi, và lệnh huỷ khoá của nó không chạy muộn: nhánh tách lại rồi
/// kho được nhả, khoá của khách mới còn nguyên. (Chờ thật chừng 10 giây: hạn chờ khoá của kho.)
#[tokio::test]
async fn an_erasure_that_found_the_key_store_locked_destroys_no_key_later() {
    TestDatabase::run(async |test| {
        let store = KeyStore(std::env::temp_dir().join(format!("keys-{}", Uuid::now_v7())));
        let builder = TestApp::builder(test)
            .setting("AUTOXIDE_SECRET_KEY", "a-configured-secret-that-is-long-enough-0123")
            .setting("AUTOXIDE_KEY_STORE", store.0.to_str().unwrap());
        let app = app_built(builder, Shop::default()).await;
        let seeded = seed(&app).await;
        settle(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let input = split(seeded.north, "a-north");
        service.start(Actor::system(), &input, None, false).await.unwrap();
        sql(&app, "UPDATE kernel_relocations SET state = 'failed'").await;
        settle(&app).await;
        let left = tenant(&app, "a-north").await;
        let (spare, north) = (left.database().clone(), left.id());
        let keys = app.api::<DataKeys>().unwrap();
        keys.init_tenant(&spare, north).await.unwrap();

        let lock = std::fs::File::create(store.0.join(".lock")).unwrap();
        lock.lock().unwrap();
        let admin = app.api::<TenantAdmin>().unwrap();
        admin.erase(Actor::system(), "a-north", "Left over.").await.unwrap_err();
        let run = service.start(Actor::system(), &input, None, false).await.unwrap().id;
        assert_eq!(service.run(run, "test").await.unwrap().state, "done");
        // Khách mới nhận khoá: xong ngay nếu không cần khoá của kho, không thì khi kho được nhả.
        let mut init = Box::pin(keys.init_tenant(&spare, north));
        let soon = tokio::time::timeout(std::time::Duration::from_millis(500), init.as_mut()).await;
        drop(lock);
        match soon {
            Ok(done) => drop(done.unwrap()),
            Err(_) => drop(init.await.unwrap()),
        }
        // Lệnh huỷ còn chờ thì thử lại khoá của kho mỗi 20 ms: để nó kịp chạy. (Máy chậm hơn thì bài chỉ bớt nhạy, không đỏ.)
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        assert_eq!(status(&app, "a-north").await, "active");
        let key = keys.tenant_key_state(&spare, north).await.unwrap();
        assert_eq!(key, TenantKeyState::Ready);
    })
    .await
    .unwrap();
}

/// Lượt tách bị huỷ để lại dòng khoá của khách mới ở đích. Nhánh tách lại vào đúng chỗ đó: lệnh huỷ khoá của một lần xoá
/// trước chạy muộn thì không chạm khoá của khách mới; nó đã chạy rồi thì khách mới có khoá khác dùng được.
#[tokio::test]
async fn a_later_split_takes_over_the_key_an_earlier_one_left() {
    for destroyed in [false, true] {
        TestDatabase::run(async |test| {
            let store = KeyStore(std::env::temp_dir().join(format!("keys-{}", Uuid::now_v7())));
            let builder = TestApp::builder(test)
                .setting("AUTOXIDE_SECRET_KEY", "a-configured-secret-that-is-long-enough-0123")
                .setting("AUTOXIDE_KEY_STORE", store.0.to_str().unwrap());
            let app = app_built(builder, Shop::default()).await;
            let seeded = seed(&app).await;
            settle(&app).await;
            let service = app.api::<TenantRelocations>().unwrap();
            let input = split(seeded.north, "a-north");
            let run = service.start(Actor::system(), &input, None, false).await.unwrap().id;
            while service.step(run, "test").await.unwrap().state != "copied" {}
            let new = tenant(&app, "a-north").await;
            let (spare, north) = (new.database().clone(), new.id());
            let keys = app.api::<DataKeys>().unwrap();
            keys.init_tenant(&spare, north).await.unwrap();
            keys.active(&spare, north, "shop.old", KeyKind::Data).await.unwrap();
            service.cancel(Actor::system(), run).await.unwrap();
            settle(&app).await;

            let provider = keys.provider().await.unwrap();
            let version = provider.tenant_key_version(north).await.unwrap().unwrap();
            if destroyed {
                assert!(provider.destroy_tenant_key(north, &version).await.unwrap());
            }
            let run = service.start(Actor::system(), &input, None, false).await.unwrap().id;
            assert_eq!(service.run(run, "test").await.unwrap().state, "done");
            assert!(!provider.destroy_tenant_key(north, &version).await.unwrap());
            let key = keys.tenant_key_state(&spare, north).await.unwrap();
            assert_eq!(key, TenantKeyState::Ready, "{destroyed}");
            for purpose in ["shop.old", "shop.new"] {
                keys.active(&spare, north, purpose, KeyKind::Data).await.unwrap();
            }
        })
        .await
        .unwrap();
    }
}

/// `keys init` không tạo khoá cho khách đang bị xoá hẳn: khoá ghi vào giữa lúc xoá sẽ bị huỷ mà dòng của nó còn lại.
#[tokio::test]
async fn no_key_is_created_for_a_tenant_being_erased() {
    TestDatabase::run(async |test| {
        let store = KeyStore(std::env::temp_dir().join(format!("keys-{}", Uuid::now_v7())));
        let pause = Arc::new(Pause::default());
        let builder = TestApp::builder(test)
            .setting("AUTOXIDE_SECRET_KEY", "a-configured-secret-that-is-long-enough-0123")
            .setting("AUTOXIDE_KEY_STORE", store.0.to_str().unwrap())
            .module(Slow(pause.clone()));
        let app = app_built(builder, Shop::default()).await;
        seed(&app).await;
        settle(&app).await;
        let a = tenant(&app, "a").await;
        let (home, id) = (a.database().clone(), a.id());
        // Khách có từ trước khi cấu hình kho khoá: chưa có khoá.
        sql(&app, "DELETE FROM kernel_tenant_keys").await;
        set(&app, "a", "suspended").await;
        let admin = app.api::<TenantAdmin>().unwrap();
        let meanwhile = async {
            pause.entered.notified().await;
            let refused = admin.init_key(id).await.unwrap_err();
            pause.go.notify_one();
            refused
        };
        let (erased, refused) =
            tokio::join!(admin.erase(Actor::system(), "a", "Closed."), meanwhile);
        erased.unwrap();
        assert_eq!(refused.code(), "tenant_provisioning_busy");
        assert_eq!(count(&home, "kernel_tenant_keys", id).await, 0);
        // Khách khác thì tạo được, và trả lại khách ngay.
        let b = tenant(&app, "b").await;
        for _ in 0..2 {
            admin.init_key(b.id()).await.unwrap();
        }
        set(&app, "b", "suspended").await;
        set(&app, "b", "active").await;
    })
    .await
    .unwrap();
}

/// Khách đang bị xoá thì chưa mở lại được. Lần xoá đã treo quá hạn thì mở lại được, và nó mất khách: khách lại bị tạm khoá
/// sau đó cũng không bị xoá tiếp.
#[tokio::test]
async fn a_tenant_reopened_during_its_erasure_is_not_erased_later() {
    for stalled in [false, true] {
        TestDatabase::run(async |test| {
            let pause = Arc::new(Pause::default());
            let builder = TestApp::builder(test).module(Slow(pause.clone()));
            let app = app_built(builder, Shop::default()).await;
            seed(&app).await;
            settle(&app).await;
            set(&app, "a", "suspended").await;
            let a = tenant(&app, "a").await;
            let admin = app.api::<TenantAdmin>().unwrap();
            let items = count(a.database(), "shop_items", a.id()).await;
            let meanwhile = async {
                pause.entered.notified().await;
                if stalled {
                    sql(&app, "UPDATE kernel_tenants SET lease_until = 0").await;
                    set(&app, "a", "active").await;
                    set(&app, "a", "suspended").await;
                } else {
                    let mut change = TenantChanges::default();
                    change.status = Some("active".to_owned());
                    let id = a.id().as_uuid();
                    let refused = admin.update(Actor::system(), id, change, None).await;
                    assert_eq!(refused.unwrap_err().code(), "tenant_provisioning_busy");
                }
                pause.go.notify_one();
            };
            let erase = admin.erase(Actor::system(), "a", "Closed.");
            let (erased, ()) = tokio::join!(erase, meanwhile);
            assert_eq!(erased.is_err(), stalled, "{erased:?}");
            let left = count(a.database(), "shop_items", a.id()).await;
            assert_eq!(left, if stalled { items } else { 0 });
        })
        .await
        .unwrap();
    }
}
