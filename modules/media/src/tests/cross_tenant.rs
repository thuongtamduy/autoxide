//! Việc quét mọi khách (G20 B4a) trên app nhiều khách: khách mặc định và `b` chung database và nơi lưu chung,
//! `c` ở database riêng với nơi lưu riêng của placement. Mỗi việc chạm đúng khách của dòng / khoá nó gặp: dữ liệu của
//! khách kia còn nguyên, nơi lưu không phục vụ một khách thì không bị đụng vì khách đó.

use std::sync::Arc;

use autoxide_kernel::module::Module as _;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::storage::{Storage, StorageLocation, StorageOpener, TenantStorage};
use autoxide_kernel::unstable::tenancy::TenantDirectory;
use autoxide_testkit::{MemoryStorage, MemoryStorageOpener, TestApp};

use super::*;
use crate::service::MediaService;

/// Thư mục (giả) của nơi lưu riêng của placement `c`.
const C_FILES: &str = "c-files";

struct World {
    app: TestApp,
    media: Arc<MediaService>,
    shared: Arc<MemoryStorage>,
    /// Nơi lưu riêng của placement `c`.
    own: Arc<MemoryStorage>,
    tenants: TenantDirectory,
}

async fn world(test: &TestDatabase) -> World {
    let shared = Arc::new(MemoryStorage::new());
    let opener = MemoryStorageOpener::new();
    let shared_api: Arc<dyn Storage> = shared.clone();
    let opener_api: Arc<dyn StorageOpener> = Arc::new(opener.clone());
    let app = TestApp::builder(test)
        .provide::<dyn Storage>(shared_api)
        .provide::<dyn StorageOpener>(opener_api)
        .provide::<dyn autoxide_kernel::unstable::ai::TextModel>(Arc::new(
            autoxide_testkit::ai::FakeTextModel::disabled(),
        ))
        .tenant("b")
        .tenant_dedicated("c")
        .module(crate::module())
        .build()
        .await
        .unwrap();
    // Placement `c` có nơi lưu riêng (khách `c` chưa có file: `force`).
    let location = StorageLocation::Local { dir: C_FILES.to_owned() };
    app.set_placement_storage("c", Some(location), true).await.unwrap();
    let tenants = app.tenant_directory(&crate::MediaModule::default().manifest());
    let media = crate::testing::service_on(shared.clone());
    World { app, media, shared, own: opener.store(C_FILES), tenants }
}

impl World {
    async fn tenant(&self, slug: &str) -> TenantContext {
        let tenant = if slug == "default" {
            self.app.default_tenant()
        } else {
            self.app.tenant(slug).await.unwrap()
        };
        assert_eq!(tenant.own_storage().is_some(), slug == "c", "{slug}");
        tenant
    }

    /// Tải một ảnh lên khách `tenant` bằng người có mọi quyền của khách đó.
    async fn upload(&self, tenant: &TenantContext, name: &str) -> Item {
        let ada = editor().in_tenant(tenant.id());
        let input = upload(name, "image/png");
        self.media.upload(tenant, &ada, input, body(&samples::png(2, 2))).await.unwrap().item
    }

    async fn has(&self, tenant: &TenantContext, key: &str) -> bool {
        let store = TenantStorage::new(self.shared.clone(), tenant);
        store.get(key).await.unwrap().is_some()
    }
}

/// Khoá (thật, ở nơi lưu) của nội dung item đủ cũ để bị coi là mồ côi.
fn old_key() -> String {
    let old = Uuid::new_v7(uuid::Timestamp::from_unix(uuid::NoContext, 1_700_000_000, 0));
    format!("media/{}/{old}", Uuid::now_v7())
}

/// Dọn thùng rác một lượt trên database chung: xoá item quá hạn của cả khách mặc định lẫn `b`, mỗi item ở khách của
/// nó; item chưa quá hạn còn nguyên.
#[tokio::test]
async fn don_thung_rac_dung_khach_cua_tung_item() {
    TestDatabase::run(async |test| {
        let w = world(test).await;
        let (main, b) = (w.tenant("default").await, w.tenant("b").await);
        let mut trashed = Vec::new();
        for tenant in [&main, &b] {
            let item = w.upload(tenant, "old.png").await;
            let ada = editor().in_tenant(tenant.id());
            w.media.trash(tenant, &ada, item.id).await.unwrap();
            assert!(w.has(tenant, &item.storage_key()).await);
            trashed.push((tenant.clone(), item));
        }
        let kept = w.upload(&b, "kept.png").await;

        let later = Timestamp::now() + Duration::from_hours(24 * 31);
        let sweep = autoxide_testkit::all_tenants(w.app.database());
        assert_eq!(w.media.purge_expired(&w.tenants, sweep, later).await.unwrap(), 2);
        for (tenant, item) in &trashed {
            assert!(!w.has(tenant, &item.storage_key()).await, "content of {}", tenant.slug());
            let gone = w.media.get(tenant, &editor().in_tenant(tenant.id()), item.id).await;
            assert_eq!(gone.unwrap_err().code(), "media.item_not_found");
        }
        w.media.get(&b, &editor().in_tenant(b.id()), kept.id).await.unwrap();
        assert!(w.has(&b, &kept.storage_key()).await);
    })
    .await
    .unwrap();
}

/// Lượt tải thẳng bỏ dở của khách mặc định và `b`: mỗi lượt xoá file và dòng ở khách của nó.
#[tokio::test]
async fn don_luot_tai_thang_dung_khach() {
    use sha2::{Digest, Sha256};
    TestDatabase::run(async |test| {
        let w = world(test).await;
        w.shared.presign(true);
        let (main, b) = (w.tenant("default").await, w.tenant("b").await);
        let png = samples::png(8, 8);
        let mut started = Vec::new();
        for tenant in [&main, &b] {
            let input = crate::library::direct::StartMediaUpload {
                name: "a.png".to_owned(),
                content_type: "image/png".to_owned(),
                size: png.len() as u64,
                sha256: autoxide_kernel::unstable::upload::hex(&Sha256::digest(&png)),
                ..Default::default()
            };
            let ada = editor().in_tenant(tenant.id());
            let (upload, link) = w.media.start_upload(tenant, &ada, input).await.unwrap();
            w.shared.put_presigned(&link.url, png.clone());
            started.push((tenant.clone(), ada, upload, link));
        }

        let later = Timestamp::now() + Duration::from_hours(3);
        let sweep = autoxide_testkit::all_tenants(w.app.database());
        assert_eq!(w.media.purge_uploads(&w.tenants, sweep, later).await.unwrap(), 2);
        for (tenant, ada, upload, link) in &started {
            let key = link.url.strip_prefix("memory://").unwrap();
            assert!(w.shared.bytes(key).is_none(), "file of {}", tenant.slug());
            let gone = w.media.complete_upload(tenant, ada, upload.id).await.unwrap_err();
            assert_eq!(gone.code(), "media.upload_not_found", "{}", tenant.slug());
        }
    })
    .await
    .unwrap();
}

/// Dọn mồ côi: mỗi khoá đối chiếu với database của khách ghi trong khoá, chỉ ở nơi lưu phục vụ khách đó. Nội dung
/// sống của mọi khách còn nguyên; khoá mang tên khách `c` nằm ở nơi lưu chung (không phục vụ `c`) không bị đụng.
#[tokio::test]
async fn don_mo_coi_dung_khach_dung_noi_luu() {
    TestDatabase::run(async |test| {
        let w = world(test).await;
        let (main, b, c) = (w.tenant("default").await, w.tenant("b").await, w.tenant("c").await);
        let mut live = Vec::new();
        for tenant in [&main, &b, &c] {
            live.push((tenant.clone(), w.upload(tenant, "live.png").await));
        }
        let prefix = |tenant: &TenantContext| tenant.storage_prefix();
        // Mồ côi thật của từng khách, ở nơi lưu phục vụ khách đó.
        let orphans = [
            (w.shared.clone(), format!("{}{}", prefix(&main), old_key())),
            (w.shared.clone(), format!("{}{}", prefix(&b), old_key())),
            (w.own.clone(), format!("{}{}", prefix(&c), old_key())),
        ];
        for (store, key) in &orphans {
            store.put(key, body(b"x")).await.unwrap();
        }
        // Khoá mang tên `c` ở nơi lưu chung: nơi này không phục vụ `c`, không đoán.
        let stray = format!("{}{}", prefix(&c), old_key());
        w.shared.put(&stray, body(b"x")).await.unwrap();
        // Nội dung sống của `c` ở nơi lưu riêng, không ở nơi lưu chung.
        let (_, c_item) = &live[2];
        assert!(
            w.own.get(&format!("{}{}", prefix(&c), c_item.storage_key())).await.unwrap().is_some()
        );

        assert_eq!(w.media.clean_orphans(&w.tenants, Timestamp::now()).await.unwrap(), 3);
        for (store, key) in &orphans {
            assert!(store.get(key).await.unwrap().is_none(), "{key}");
        }
        assert!(w.shared.get(&stray).await.unwrap().is_some(), "a store that does not serve `c`");
        for (tenant, item) in &live {
            assert!(w.has(tenant, &item.storage_key()).await, "live content of {}", tenant.slug());
        }
    })
    .await
    .unwrap();
}
