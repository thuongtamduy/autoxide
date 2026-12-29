//! `purge-copy` (và lệnh huỷ lại dọn phần sót của lượt tách hỏng) xoá dòng và file dưới ID của một khách ở nơi nó không ở.
//! Trong lúc đó khách không được dời đi; bên xoá bị treo tới hết hạn giữ khách mà khách đã được dời thì nó dừng, vì nơi mới
//! có thể dùng chung database hay nơi lưu file với bản sao. Chạy trên cả SQLite và Postgres.

use super::stalled::{deliver, lapse, postgres, stall, unless_blocked};
use super::*;
use autoxide_kernel::error::Error;
use autoxide_kernel::host::tenancy::{NewPlacement, Placements};
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::storage::{Storage, StorageLocation, StorageOpener, StoredFile};
use autoxide_kernel::unstable::tenancy::{PlacementKind, TenantMoves};
use autoxide_testkit::{MemoryStorage, MemoryStorageOpener};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Notify;

/// Nơi lưu dừng được một lần: ngay sau khi liệt kê file (`at_list`: người gọi đang cầm danh sách sắp xoá), hay ngay trước
/// khi xoá một file (`at_delete`: đã hỏi xong là còn được xoá).
#[derive(Default)]
pub(super) struct Gated {
    inner: MemoryStorage,
    pub(super) at_list: AtomicBool,
    pub(super) at_delete: AtomicBool,
    pub(super) entered: Notify,
    pub(super) go: Notify,
}

impl Gated {
    async fn pause(&self, at: &AtomicBool) {
        if at.swap(false, Ordering::SeqCst) {
            self.entered.notify_one();
            self.go.notified().await;
        }
    }
}

#[async_trait::async_trait]
impl Storage for Gated {
    async fn put(&self, key: &str, content: ByteStream) -> Result<u64, Error> {
        self.inner.put(key, content).await
    }
    async fn get(&self, key: &str) -> Result<Option<StoredFile>, Error> {
        self.inner.get(key).await
    }
    async fn delete(&self, key: &str) -> Result<(), Error> {
        self.pause(&self.at_delete).await;
        self.inner.delete(key).await
    }
    async fn keys(&self) -> Result<Vec<String>, Error> {
        self.inner.keys().await
    }
    async fn keys_with_prefix(&self, prefix: &str) -> Result<Vec<String>, Error> {
        let keys = self.inner.keys_with_prefix(prefix).await?;
        self.pause(&self.at_list).await;
        Ok(keys)
    }
}

pub(super) async fn put(store: &dyn Storage, key: &str) {
    let content = bytes::Bytes::from_static(b"photo");
    store.put(key, Box::pin(futures_util::stream::iter([Ok(content)]))).await.unwrap();
}

/// Bên đang giữ khách `id` coi như đã treo quá hạn giữ.
async fn let_go(app: &TestApp, id: TenantId) {
    let lapsed = Query::update()
        .table(Alias::new("kernel_tenants"))
        .value(Alias::new("lease_until"), 0i64)
        .and_where(Expr::col(Alias::new("id")).eq(id.as_uuid()))
        .and_where(Expr::col(Alias::new("lease_until")).is_not_null())
        .to_owned();
    app.database().write().execute(&lapsed).await.unwrap();
}

struct Site {
    app: TestApp,
    shared: Arc<Gated>,
    moves: Arc<TenantMoves>,
    photo: String,
}

/// Khách `a` ở `spare` (nơi lưu riêng), bản sao của nó còn ở `main` (nơi lưu chung, như `third`).
async fn kept_at_main(test: &TestDatabase) -> Site {
    let shared = Arc::new(Gated::default());
    let api: Arc<dyn Storage> = shared.clone();
    let opener: Arc<dyn StorageOpener> = Arc::new(MemoryStorageOpener::new());
    let builder = TestApp::builder(test)
        .placement("third")
        .provide::<dyn Storage>(api)
        .provide::<dyn StorageOpener>(opener);
    let app = app_built(builder, Shop::default()).await;
    seed(&app).await;
    deliver(&app).await;
    let own = Some(StorageLocation::Local { dir: "x".into() });
    placements(&app).set_storage("spare", own, false).await.unwrap();
    let photo = format!("tenants/{}/photo.jpg", tenant(&app, "a").await.id());
    put(&*shared, &photo).await;
    let moves = app.api::<TenantMoves>().unwrap();
    let site = Site { app, shared, moves, photo };
    site.move_to("spare", true).await.unwrap();
    site
}

fn placements(app: &TestApp) -> Placements {
    autoxide_kernel::host::tenancy::placements(app.modules(), app.registry()).unwrap()
}

impl Site {
    async fn move_to(&self, place: &str, keep_source: bool) -> Result<(), Error> {
        let moving = self.moves.start(Actor::system(), "a", place, keep_source, false).await?.id;
        self.app.skip_move_wait().await.unwrap();
        assert_eq!(self.moves.run(moving, "test").await.unwrap().state, "done");
        deliver(&self.app).await;
        Ok(())
    }
}

#[tokio::test]
async fn dang_xoa_ban_sao_thi_khach_chua_doi_duoc() {
    TestDatabase::run(async |test| {
        let site = kept_at_main(test).await;
        site.shared.at_delete.store(true, Ordering::SeqCst);
        let (purged, ()) = tokio::join!(site.moves.purge("a", "main"), async {
            site.shared.entered.notified().await;
            // Bên xoá đã hỏi xong, sắp xoá một file ở đúng nơi khách muốn tới.
            for place in ["main", "third"] {
                let plan = site.moves.plan("a", place, false, Language::En).await.unwrap();
                assert!(
                    plan.blocking.iter().any(|why| why.code == "tenant_provisioning_busy"),
                    "{plan:?}"
                );
                let refused = site.move_to(place, false).await.unwrap_err();
                assert_eq!(refused.code(), "tenant_provisioning_busy");
            }
            let twice = site.moves.purge("a", "main").await.unwrap_err();
            assert_eq!(twice.code(), "tenant_provisioning_busy");
            site.shared.go.notify_one();
        });
        purged.unwrap();
        assert!(site.shared.get(&site.photo).await.unwrap().is_none());
        // Xong là trả khách ngay.
        site.move_to("main", false).await.unwrap();
        assert!(site.shared.get(&site.photo).await.unwrap().is_some());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ben_xoa_ban_sao_treo_roi_khach_sang_noi_thu_ba_chung_noi_luu_thi_con_file() {
    TestDatabase::run(async |test| {
        let site = kept_at_main(test).await;
        site.shared.at_list.store(true, Ordering::SeqCst);
        let (purged, ()) = tokio::join!(site.moves.purge("a", "main"), async {
            site.shared.entered.notified().await;
            let_go(&site.app, tenant(&site.app, "a").await.id()).await;
            site.move_to("third", false).await.unwrap();
            site.shared.go.notify_one();
        });
        assert_eq!(purged.unwrap_err().code(), "tenant_moving");
        assert!(site.shared.get(&site.photo).await.unwrap().is_some(), "deleted while it serves");
    })
    .await
    .unwrap();
}

/// Như trên với dòng: hai placement `e1`, `e2` cùng trỏ một database, bên xoá treo ở bất kỳ câu nào.
#[tokio::test]
async fn ben_xoa_ban_sao_treo_roi_khach_sang_placement_chung_database_thi_con_dong() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        seed(&app).await;
        deliver(&app).await;
        let url = test.extra_database().await.unwrap();
        let places = placements(&app);
        for name in ["e1", "e2"] {
            let new = NewPlacement::new(name, PlacementKind::Dedicated, url.parse().unwrap());
            places.add(new).await.unwrap();
        }
        places.up_all().await.unwrap();
        let moves = app.api::<TenantMoves>().unwrap();
        let a = tenant(&app, "a").await;
        let before = dump(app.database(), a.id()).await;
        let to = async |place: &str| {
            let id = moves.start(Actor::system(), "a", place, false, false).await?.id;
            app.skip_move_wait().await.unwrap();
            moves.run(id, "test").await
        };
        // Mỗi placement một bộ kết nối riêng tới database đó.
        let mut pools = Vec::new();
        for name in ["e1", "e2"] {
            assert_eq!(to(name).await.unwrap().state, "done");
            pools.push(tenant(&app, "a").await.database().clone());
            deliver(&app).await;
            assert_eq!(to("main").await.unwrap().state, "done");
            deliver(&app).await;
        }
        let [twin, extra] = pools.try_into().unwrap();
        let mut tried = 0;
        let stride = if postgres(&extra) { 3 } else { 1 };
        for times in (1..).step_by(stride) {
            deliver(&app).await;
            let mut purge = Box::pin(moves.purge("a", "e1"));
            if stall(purge.as_mut(), times).await {
                break;
            }
            let moved = unless_blocked(&app, &[&extra, &twin], async {
                let_go(&app, a.id()).await;
                to("e2").await
            })
            .await;
            let purged = purge.await;
            if let Some(moved) = moved {
                assert_eq!(moved.unwrap().state, "done", "{times}");
                assert_eq!(dump(&extra, a.id()).await, before, "{times}: {purged:?}");
                tried += 1;
            } else {
                let dropped = Query::update()
                    .table(Alias::new("kernel_tenant_moves"))
                    .value(Alias::new("runner_until"), Option::<Timestamp>::None)
                    .to_owned();
                app.database().write().execute(&dropped).await.unwrap();
                let _ = moves.abort("a").await;
                let_go(&app, a.id()).await;
            }
            deliver(&app).await;
            assert_eq!(tenant(&app, "a").await.status().as_str(), "active", "{times}");
            if count(&extra, "shop_items", a.id()).await > 0 {
                assert_eq!(to("main").await.unwrap().state, "done", "{times}");
            }
        }
        assert!(tried > 0);
    })
    .await
    .unwrap();
}

/// Lượt tách nhánh bắc đã hỏng, dòng nó chép còn ở `spare`.
async fn left(app: &TestApp, spare: &Database, seeded: &Seeded) -> Uuid {
    let service = app.api::<TenantRelocations>().unwrap();
    let new = service.start(Actor::system(), &split(seeded.north), None, false).await;
    let run = new.unwrap().id;
    while service.step(run, "test").await.unwrap().state != "copied" {}
    leftovers::stuck(spare, "DELETE ON shop_items", true).await;
    assert_eq!(service.cancel(Actor::system(), run).await.unwrap().state, "failed");
    leftovers::stuck(spare, "DELETE ON shop_items", false).await;
    deliver(app).await;
    run
}

/// Bên dọn phần sót treo quá hạn giữ, nhánh được tách lại xong, bên cũ tỉnh lại: khách mới còn nguyên dòng. Treo ở từng
/// điểm đầu của lệnh, tới lúc nó đã xoá dòng mà chưa commit.
#[tokio::test]
async fn ben_don_phan_sot_treo_roi_nhanh_tach_lai_thi_con_dong() {
    let mut tried = 0;
    for times in 1..=12 {
        TestDatabase::run(async |test| {
            let app = app(test).await;
            let seeded = seed(&app).await;
            let spare = move_taken::spare(&app, &seeded).await;
            deliver(&app).await;
            let service = app.api::<TenantRelocations>().unwrap();
            let north = TenantId::from_uuid(seeded.north.as_uuid());
            let run = left(&app, &spare, &seeded).await;
            let mut stale = Box::pin(service.cancel(Actor::system(), run));
            assert!(!stall(stale.as_mut(), times).await, "{times}");
            let again = unless_blocked(&app, &[&spare], async {
                lapse(&app, "kernel_relocations", run).await;
                let new = service.start(Actor::system(), &split(seeded.north), None, false).await;
                service.run(new.unwrap().id, "other").await.unwrap().state
            })
            .await;
            let Some(state) = again else { return };
            assert_eq!(state, "done", "{times}");
            let before = dump(&spare, north).await;
            assert!(!before.is_empty());
            let woke = stale.await.map(|run| run.state);
            assert_eq!(dump(&spare, north).await, before, "{times}: {woke:?}");
            tried += 1;
        })
        .await
        .unwrap();
    }
    assert!(tried > 0);
}

/// Như trên với file: bên cũ đang cầm danh sách file sắp xoá.
#[tokio::test]
async fn ben_don_phan_sot_treo_roi_nhanh_tach_lai_thi_con_file() {
    TestDatabase::run(async |test| {
        let store = Arc::new(Gated::default());
        let api: Arc<dyn Storage> = store.clone();
        let builder = TestApp::builder(test).provide::<dyn Storage>(api);
        let app = app_built(builder, Shop::default()).await;
        let seeded = seed(&app).await;
        let spare = move_taken::spare(&app, &seeded).await;
        deliver(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let run = left(&app, &spare, &seeded).await;
        let photo = format!("tenants/{}/photo.jpg", seeded.north.as_uuid());
        put(&*store, &photo).await;
        store.at_list.store(true, Ordering::SeqCst);
        let (stale, ()) = tokio::join!(service.cancel(Actor::system(), run), async {
            store.entered.notified().await;
            lapse(&app, "kernel_relocations", run).await;
            let new = service.start(Actor::system(), &split(seeded.north), None, false).await;
            assert_eq!(service.run(new.unwrap().id, "other").await.unwrap().state, "done");
            put(&*store, &photo).await;
            store.go.notify_one();
        });
        assert_eq!(stale.unwrap_err().code(), "tenancy.relocation_in_progress");
        assert!(store.get(&photo).await.unwrap().is_some(), "deleted while it serves");
    })
    .await
    .unwrap();
}

/// Lệnh huỷ lại đang xoá file của một khách chưa từng mở: nhánh đó chưa tách lại được, xong rồi thì được.
#[tokio::test]
async fn dang_don_phan_sot_thi_nhanh_chua_tach_lai_duoc() {
    TestDatabase::run(async |test| {
        let store = Arc::new(Gated::default());
        let api: Arc<dyn Storage> = store.clone();
        let builder = TestApp::builder(test).provide::<dyn Storage>(api);
        let app = app_built(builder, Shop::default()).await;
        let seeded = seed(&app).await;
        let spare = move_taken::spare(&app, &seeded).await;
        deliver(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let north = TenantId::from_uuid(seeded.north.as_uuid());
        let started = async || {
            let new = service.start(Actor::system(), &split(seeded.north), None, false).await;
            new.map(|run| run.id)
        };
        let run = started().await.unwrap();
        while service.step(run, "test").await.unwrap().state != "copied" {}
        let left = format!("tenants/{north}/shop/{}/photo", Uuid::now_v7());
        put(&*store, &left).await;
        leftovers::stuck(&spare, "DELETE ON shop_items", true).await;
        assert_eq!(service.cancel(Actor::system(), run).await.unwrap().state, "failed");
        leftovers::stuck(&spare, "DELETE ON shop_items", false).await;
        deliver(&app).await;

        store.at_delete.store(true, Ordering::SeqCst);
        let (cleaned, ()) = tokio::join!(service.cancel(Actor::system(), run), async {
            store.entered.notified().await;
            let busy = "tenancy.relocation_in_progress";
            assert_eq!(started().await.unwrap_err().code(), busy);
            assert_eq!(service.cancel(Actor::system(), run).await.unwrap_err().code(), busy);
            store.go.notify_one();
        });
        cleaned.unwrap();
        assert!(store.get(&left).await.unwrap().is_none());
        assert_eq!(dump(&spare, north).await, Vec::<String>::new());
        let again = started().await.unwrap();
        assert_eq!(service.run(again, "test").await.unwrap().state, "done");
        assert_eq!(count(&spare, "shop_items", north).await, 2);
    })
    .await
    .unwrap();
}

/// `purge-copy` treo ở bất kỳ câu nào tới hết hạn giữ khách, khách được dời tới chính placement đó: dữ liệu của khách còn
/// nguyên.
#[tokio::test]
async fn xoa_ban_sao_treo_roi_khach_doi_toi_do_thi_khong_xoa() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let spare = move_taken::spare(&app, &seeded).await;
        deliver(&app).await;
        let moves = app.api::<TenantMoves>().unwrap();
        let a = tenant(&app, "a").await.id();
        let to = async |place: &str| {
            let id = moves.start(Actor::system(), "a", place, false, false).await?.id;
            app.skip_move_wait().await.unwrap();
            moves.run(id, "test").await
        };
        let before = dump(app.database(), a).await;
        let (mut tried, mut refused) = (0, 0);
        // SQLite: bên treo giữ kết nối ghi ở gần hết các câu, nên phải xét từng câu; Postgres thưa hơn cho nhanh.
        let stride = if postgres(&spare) { 3 } else { 1 };
        for times in (1..).step_by(stride) {
            let mut purge = Box::pin(moves.purge("a", "spare"));
            if stall(purge.as_mut(), times).await {
                break;
            }
            let moved = unless_blocked(&app, &[&spare], async {
                let_go(&app, a).await;
                to("spare").await
            })
            .await;
            let purged = purge.await;
            if let Some(moved) = moved {
                assert_eq!(moved.unwrap().state, "done", "{times}");
                assert_eq!(dump(&spare, a).await, before, "{times}: {purged:?}");
                tried += 1;
                refused +=
                    usize::from(purged.is_err_and(|error| error.code() == "tenant_purge_current"));
            } else {
                // Lượt dời bị bỏ giữa chừng (chờ thứ bên kia đang giữ): huỷ nó, nếu nó đã kịp bắt đầu.
                let dropped = Query::update()
                    .table(Alias::new("kernel_tenant_moves"))
                    .value(Alias::new("runner_until"), Option::<Timestamp>::None)
                    .to_owned();
                app.database().write().execute(&dropped).await.unwrap();
                let _ = moves.abort("a").await;
                let_go(&app, a).await;
            }
            deliver(&app).await;
            assert_eq!(tenant(&app, "a").await.status().as_str(), "active", "{times}");
            if count(&spare, "shop_items", a).await > 0 {
                assert_eq!(to("main").await.unwrap().state, "done", "{times}");
                deliver(&app).await;
            }
        }
        // SQLite: bên treo có thể giữ kết nối ghi duy nhất ở mọi câu, tuỳ nhịp máy.
        assert!(refused > 0 || !postgres(&spare), "{tried}");
    })
    .await
    .unwrap();
}
