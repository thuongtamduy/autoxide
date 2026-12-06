//! Chế độ nghỉ (bước 70 P9): `media` có trong chương trình nhưng đang tắt vẫn góp phần vào bản xuất dữ
//! liệu cá nhân và vẫn bỏ liên kết item tới người đó khi tài khoản bị xoá — bảng của nó còn từ hồi module chạy.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::module::Manifest;
use autoxide_kernel::privacy::USER_DELETED;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::module::Modules;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

/// Module đứng tên cho module mà `media` phụ thuộc (`ai`, `files`): bộ chọn module chỉ cần tên
/// có mặt; module tắt không dùng gì của chúng.
struct Stand(&'static str);

impl autoxide_kernel::module::Module for Stand {
    fn manifest(&self) -> Manifest {
        Manifest::new(self.0, "")
    }
}

/// App có `media` nhưng tắt, cùng bảng của `media` ở database chính như hồi nó còn chạy.
async fn dormant_app(test: &TestDatabase) -> (TestApp, TenantContext) {
    let app = TestApp::builder(test)
        .module(Stand("ai"))
        .module(Stand("files"))
        .module_turned_off(crate::module())
        .build()
        .await
        .unwrap();
    assert!(app.modules().inactive().iter().any(|module| module.name == "media"));
    assert!(
        app.modules().user_deleted_receivers().contains(&"media"),
        "{:?}",
        app.modules().user_deleted_receivers()
    );
    let migrator = Modules::new(vec![Box::new(crate::module())]).unwrap().migrator().unwrap();
    migrator.up(app.database()).await.unwrap();
    let tenant = app.default_tenant();
    (app, tenant)
}

fn user_deleted(tenant: &TenantContext, user: Uuid) -> Delivered {
    Delivered::new(tenant.clone(), "auth", USER_DELETED.to_owned(), json!({"before": {"id": user}}))
}

#[tokio::test]
async fn module_tat_van_xuat_va_xoa_du_lieu_ca_nhan() {
    TestDatabase::run(async |test| {
        let (app, tenant) = dormant_app(test).await;
        let user = Uuid::now_v7();
        let now = Timestamp::now();
        let id = Uuid::now_v7();
        let row = crate::entity::item::Model {
            id,
            tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
            folder_id: crate::entity::ROOT,
            name: "photo.png".into(),
            name_key: "photo.png".into(),
            content_type: "image/png".into(),
            size: 3,
            sha256: String::new(),
            width: None,
            height: None,
            alt: String::new(),
            title: String::new(),
            caption: String::new(),
            decorative: false,
            alt_ai_assisted: false,
            visibility: "private".into(),
            version_id: Uuid::now_v7(),
            uploaded_by: Some(user),
            org_id: Some(tenant.id().as_uuid()),
            created_at: now,
            updated_at: now,
            trashed_at: None,
        };
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction.insert(row).exec().await.unwrap();
        transaction.commit().await.unwrap();

        let exported = app.modules().personal_data().export(&tenant, user).await.unwrap();
        assert_eq!(exported["media"][0]["name"], "photo.png", "{exported:?}");

        // Xoá tài khoản: item vẫn giữ, chỉ bỏ người tải lên; nhận lại event cũng vậy.
        let deleted = user_deleted(&tenant, user);
        crate::service::DormantPrivacy.handle(&deleted).await.unwrap();
        crate::service::DormantPrivacy.handle(&deleted).await.unwrap();
        let item = tenant
            .db()
            .read()
            .find::<crate::entity::item::Model>()
            .filter(crate::entity::item::Model::ID.eq(id))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(item.uploaded_by, None);
        let exported = app.modules().personal_data().export(&tenant, user).await.unwrap();
        assert_eq!(exported["media"], json!([]));
    })
    .await
    .unwrap();
}

/// Module tắt vẫn dọn thùng rác theo hạn (`DormantContext::retention_job`): worker chạy `media.purge_trash` theo
/// lịch của nó ở database có bảng của `media` — item nằm trong thùng rác quá `AUTOXIDE_MEDIA_TRASH_DAYS` bị xoá cả
/// dòng lẫn nội dung dù module không chạy; item mới vào thùng rác giữ nguyên.
#[tokio::test]
async fn module_tat_van_don_thung_rac_theo_han() {
    use std::sync::Arc;

    use autoxide_kernel::job::JobStatus;
    use autoxide_kernel::time::Duration;
    use autoxide_kernel::unstable::storage::{Storage, TenantStorage};

    use crate::entity::item::{Model as Item, storage_key};

    TestDatabase::run(async |test| {
        let storage: Arc<dyn Storage> = Arc::new(autoxide_testkit::MemoryStorage::default());
        let app = TestApp::builder(test)
            .module(Stand("ai"))
            .module(Stand("files"))
            .provide::<dyn Storage>(storage.clone())
            .module_turned_off(crate::module())
            // Database chưa từng có bảng của `media`: worker bỏ qua nó, không lỗi.
            .placement("spare")
            .build()
            .await
            .unwrap();
        let migrator = Modules::new(vec![Box::new(crate::module())]).unwrap().migrator().unwrap();
        migrator.up(app.database()).await.unwrap();
        let tenant = app.default_tenant();
        let now = Timestamp::now();
        let item = |name: &str, trashed_at: Timestamp| Item {
            id: Uuid::now_v7(),
            tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
            folder_id: crate::entity::ROOT,
            name: name.into(),
            name_key: name.into(),
            content_type: "image/png".into(),
            size: 3,
            sha256: name.into(),
            width: None,
            height: None,
            alt: String::new(),
            title: String::new(),
            caption: String::new(),
            decorative: false,
            alt_ai_assisted: false,
            visibility: "private".into(),
            version_id: Uuid::now_v7(),
            uploaded_by: None,
            org_id: Some(tenant.id().as_uuid()),
            created_at: trashed_at,
            updated_at: trashed_at,
            trashed_at: Some(trashed_at),
        };
        let expired = item("old.png", now - Duration::from_hours(24 * 400));
        let fresh = item("new.png", now);
        let store = TenantStorage::new(storage.clone(), &tenant);
        for row in [&expired, &fresh] {
            let body = futures_util::stream::iter([Ok(bytes::Bytes::from_static(b"png"))]);
            store.put(&storage_key(row.id, row.version_id), Box::pin(body)).await.unwrap();
        }
        let (expired_key, fresh_key) = (expired.storage_key(), fresh.storage_key());
        let fresh_id = fresh.id;
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction.insert(expired).exec().await.unwrap();
        transaction.insert(fresh).exec().await.unwrap();
        transaction.commit().await.unwrap();

        let worker = app.modules().worker(1).unwrap();
        worker.run_once().await.unwrap();
        let done = worker.list("media", JobStatus::Completed, 10).await.unwrap();
        assert!(done.iter().any(|job| job.kind == "media.purge_trash"), "{done:?}");
        assert!(worker.list("media", JobStatus::Failed, 10).await.unwrap().is_empty());

        let left: Vec<Uuid> = tenant
            .db()
            .read()
            .find::<Item>()
            .all()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .collect();
        assert_eq!(left, vec![fresh_id]);
        assert!(store.get(&expired_key).await.unwrap().is_none(), "the expired content is deleted");
        assert!(store.get(&fresh_key).await.unwrap().is_some());
    })
    .await
    .unwrap();
}

/// Module tắt vẫn dọn nội dung mồ côi (`media.clean_orphans`): xoá item mà xoá file lỗi thì dòng đã mất, file còn
/// — không có job này thì file nằm lại mãi khi module tắt. Nội dung cũ không có dòng bị xoá; nội dung của item còn
/// dòng và nội dung mới (chưa qua hạn chờ) giữ nguyên.
#[tokio::test]
async fn module_tat_van_don_noi_dung_mo_coi() {
    use std::sync::Arc;

    use autoxide_kernel::job::JobStatus;
    use autoxide_kernel::unstable::storage::Storage;

    use crate::entity::item::Model as Item;

    TestDatabase::run(async |test| {
        let storage: Arc<dyn Storage> = Arc::new(autoxide_testkit::MemoryStorage::default());
        let app = TestApp::builder(test)
            .module(Stand("ai"))
            .module(Stand("files"))
            .provide::<dyn Storage>(storage.clone())
            .module_turned_off(crate::module())
            .build()
            .await
            .unwrap();
        let migrator = Modules::new(vec![Box::new(crate::module())]).unwrap().migrator().unwrap();
        migrator.up(app.database()).await.unwrap();
        let tenant = app.default_tenant();
        let old = Uuid::new_v7(uuid::Timestamp::from_unix(uuid::NoContext, 1_700_000_000, 0));
        let live = Item {
            id: Uuid::now_v7(),
            tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
            folder_id: crate::entity::ROOT,
            name: "live.png".into(),
            name_key: "live.png".into(),
            content_type: "image/png".into(),
            size: 1,
            sha256: "live".into(),
            width: None,
            height: None,
            alt: String::new(),
            title: String::new(),
            caption: String::new(),
            decorative: false,
            alt_ai_assisted: false,
            visibility: "private".into(),
            version_id: old,
            uploaded_by: None,
            org_id: Some(tenant.id().as_uuid()),
            created_at: Timestamp::now(),
            updated_at: Timestamp::now(),
            trashed_at: None,
        };
        let live_key = live.storage_key();
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction.insert(live).exec().await.unwrap();
        transaction.commit().await.unwrap();
        let orphan = format!("media/{}/{old}", Uuid::now_v7());
        let fresh = format!("media/{}/{}", Uuid::now_v7(), Uuid::now_v7());
        for key in [&live_key, &orphan, &fresh] {
            let body = futures_util::stream::iter([Ok(bytes::Bytes::from_static(b"x"))]);
            storage.put(key, Box::pin(body)).await.unwrap();
        }

        let worker = app.modules().worker(1).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let done = worker.list("media", JobStatus::Completed, 10).await.unwrap();
        assert!(done.iter().any(|job| job.kind == "media.clean_orphans"), "{done:?}");
        assert!(worker.list("media", JobStatus::Failed, 10).await.unwrap().is_empty());
        let mut expected = vec![live_key, fresh];
        expected.sort();
        let media: Vec<String> = storage
            .keys()
            .await
            .unwrap()
            .into_iter()
            .filter(|key| key.starts_with("media/"))
            .collect();
        assert_eq!(media, expected);
    })
    .await
    .unwrap();
}

/// Module tắt, khách ở placement có kho file riêng mà bản cài không có kho chung: item quá hạn trong thùng rác vẫn
/// bị xoá cả dòng lẫn nội dung ở kho riêng của placement thay vì báo "không có kho file".
#[tokio::test]
async fn module_tat_xoa_thung_rac_o_kho_rieng_cua_placement() {
    use std::sync::Arc;

    use autoxide_kernel::event::Actor;
    use autoxide_kernel::unstable::storage::{Storage, TenantStorage};

    use crate::entity::item::Model as Item;

    TestDatabase::run(async |test| {
        let (_app, tenant) = dormant_app(test).await;
        let own: Arc<dyn Storage> = Arc::new(autoxide_testkit::MemoryStorage::default());
        let tenant = tenant.with_storage(own.clone());
        let now = Timestamp::now();
        let item = Item {
            id: Uuid::now_v7(),
            tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
            folder_id: crate::entity::ROOT,
            name: "old.png".into(),
            name_key: "old.png".into(),
            content_type: "image/png".into(),
            size: 1,
            sha256: "old".into(),
            width: None,
            height: None,
            alt: String::new(),
            title: String::new(),
            caption: String::new(),
            decorative: false,
            alt_ai_assisted: false,
            visibility: "private".into(),
            version_id: Uuid::now_v7(),
            uploaded_by: None,
            org_id: Some(tenant.id().as_uuid()),
            created_at: now,
            updated_at: now,
            trashed_at: Some(now),
        };
        let key = item.storage_key();
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction.insert(item.clone()).exec().await.unwrap();
        transaction.commit().await.unwrap();
        let store = TenantStorage::new(own.clone(), &tenant);
        let body = futures_util::stream::iter([Ok(bytes::Bytes::from_static(b"x"))]);
        store.put(&key, Box::pin(body)).await.unwrap();

        let trash = crate::trash::Trash { trash_days: 1, outbox: None, storage: None };
        assert!(trash.purge_item(&tenant, Actor::system(), &item).await.unwrap());
        assert!(
            store.get(&key).await.unwrap().is_none(),
            "the content is deleted in the placement's store"
        );
        assert!(tenant.db().read().find::<Item>().all().await.unwrap().is_empty());
    })
    .await
    .unwrap();
}
