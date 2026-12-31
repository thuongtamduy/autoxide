//! Chế độ nghỉ: `files` có trong chương trình nhưng đang tắt vẫn góp phần vào bản xuất dữ
//! liệu cá nhân và vẫn xoá file của người đó khi tài khoản bị xoá — bảng của nó còn từ hồi module chạy.

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::privacy::USER_DELETED;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::module::Modules;
use autoxide_kernel::unstable::storage::Storage as _;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

/// App có `files` nhưng tắt, cùng bảng của `files` ở database chính như hồi nó còn chạy.
async fn dormant_app(test: &TestDatabase) -> (TestApp, TenantContext) {
    let app = TestApp::builder(test).module_turned_off(crate::module()).build().await.unwrap();
    assert!(app.modules().inactive().iter().any(|module| module.name == "files"));
    assert!(
        app.modules().user_deleted_receivers().contains(&"files"),
        "{:?}",
        app.modules().user_deleted_receivers()
    );
    let migrator = Modules::new(vec![Box::new(crate::module())]).unwrap().migrator().unwrap();
    migrator.up(app.database()).await.unwrap();
    let tenant = app.default_tenant();
    (app, tenant)
}

async fn insert(tenant: &TenantContext, row: crate::entity::FileRow) {
    let transaction = tenant.db().begin_write().await.unwrap();
    transaction.insert(row).exec().await.unwrap();
    transaction.commit().await.unwrap();
}

async fn find(
    tenant: &TenantContext,
    id: Uuid,
) -> Result<Option<crate::entity::FileRow>, autoxide_kernel::error::Error> {
    use crate::entity::FileRow;
    // Kể cả dòng trong thùng rác: việc xoá tài khoản đưa file vào thùng rác trước khi xoá nội dung (`claim_erasable`).
    tenant.db().read().find::<FileRow>().with_deleted().filter(FileRow::ID.eq(id)).one().await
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
        let row = crate::entity::FileRow {
            deleted_at: None,
            deleted_by: None,
            published_at: None,
            withheld_at: None,
            width: None,
            height: None,
            expires_at: None,
            measured: None,
            measure_again_at: None,
            alt_text: None,
            labels: None,
            id,
            tenant_id: TenantKey::new(tenant.id()),
            owner_id: user,
            name: "notes.txt".into(),
            content_type: "text/plain".into(),
            size: 3,
            sha256: String::new(),
            created_at: now,
            updated_at: now,
            search_text: String::new(),
            scan_status: crate::entity::SCAN_UNSCANNED.to_owned(),
            scan_threat: None,
            scanned_at: None,
            scan_id: None,
        };
        insert(&tenant, row).await;

        let exported = app.export_personal_data(&tenant, user).await.unwrap();
        assert_eq!(exported["files"]["files"][0]["name"], "notes.txt", "{exported:?}");

        // Không có kho (module tắt không mở được kho): không xoá dở — lỗi để event được thử lại, dòng còn.
        let deleted = user_deleted(&tenant, user);
        let blind = crate::service::DormantPrivacy { storage: None };
        assert!(blind.handle(&deleted).await.is_err());
        let left = find(&tenant, id).await;
        assert!(left.unwrap().is_some());

        // `files` tắt vẫn mở kho từ cấu hình của nó và chia cho kernel: xoá tài khoản xoá cả nội dung file.
        assert!(app.api::<dyn autoxide_kernel::unstable::storage::Storage>().is_none());
        let storage =
            app.registry().shared_storage().unwrap().expect("dormant `files` shares its storage");
        let store =
            autoxide_kernel::unstable::storage::TenantStorage::new(storage.clone(), &tenant);
        let key = crate::entity::storage_key(id);
        let body = futures_util::stream::iter([Ok(bytes::Bytes::from_static(b"abc"))]);
        store.put(&key, Box::pin(body)).await.unwrap();
        assert!(store.get(&key).await.unwrap().is_some());
        let privacy = crate::service::DormantPrivacy { storage: Some(storage) };
        privacy.handle(&deleted).await.unwrap();
        privacy.handle(&deleted).await.unwrap();
        assert!(find(&tenant, id).await.unwrap().is_none());
        assert!(store.get(&key).await.unwrap().is_none(), "the stored content is deleted too");
        let exported = app.export_personal_data(&tenant, user).await.unwrap();
        assert_eq!(exported["files"], json!({"files": [], "uploads": [], "share_links": []}));
    })
    .await
    .unwrap();
}

/// Kho xoá luôn lỗi (mạng, quyền): lỗi đó không được nuốt.
struct FailingDeletes(autoxide_testkit::MemoryStorage);

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::storage::Storage for FailingDeletes {
    async fn put(
        &self,
        key: &str,
        content: autoxide_kernel::stream::ByteStream,
    ) -> Result<u64, autoxide_kernel::error::Error> {
        self.0.put(key, content).await
    }

    async fn get(
        &self,
        key: &str,
    ) -> Result<Option<autoxide_kernel::unstable::storage::StoredFile>, autoxide_kernel::error::Error>
    {
        self.0.get(key).await
    }

    async fn delete(&self, _key: &str) -> Result<(), autoxide_kernel::error::Error> {
        Err(autoxide_kernel::error::Error::internal("the storage refused to delete"))
    }

    async fn keys(&self) -> Result<Vec<String>, autoxide_kernel::error::Error> {
        self.0.keys().await
    }
}

/// Xoá nội dung lỗi: không xoá dòng, trả lỗi — event được thử lại và lần sau xoá trọn, nội dung không nằm
/// lại mà event tính là xong.
#[tokio::test]
async fn xoa_noi_dung_loi_thi_giu_dong_va_bao_loi() {
    TestDatabase::run(async |test| {
        let (_app, tenant) = dormant_app(test).await;
        let user = Uuid::now_v7();
        let id = Uuid::now_v7();
        let row = crate::entity::FileRow {
            deleted_at: None,
            deleted_by: None,
            published_at: None,
            withheld_at: None,
            width: None,
            height: None,
            expires_at: None,
            measured: None,
            measure_again_at: None,
            alt_text: None,
            labels: None,
            id,
            tenant_id: TenantKey::new(tenant.id()),
            owner_id: user,
            name: "photo.jpg".into(),
            content_type: "image/jpeg".into(),
            size: 3,
            sha256: String::new(),
            created_at: Timestamp::now(),
            updated_at: Timestamp::now(),
            search_text: String::new(),
            scan_status: crate::entity::SCAN_UNSCANNED.to_owned(),
            scan_threat: None,
            scanned_at: None,
            scan_id: None,
        };
        insert(&tenant, row).await;
        let storage: std::sync::Arc<dyn autoxide_kernel::unstable::storage::Storage> =
            std::sync::Arc::new(FailingDeletes(autoxide_testkit::MemoryStorage::default()));
        let privacy = crate::service::DormantPrivacy { storage: Some(storage) };
        assert!(privacy.handle(&user_deleted(&tenant, user)).await.is_err());
        let left = find(&tenant, id).await;
        assert!(left.unwrap().is_some(), "the row stays until the content is deleted");
    })
    .await
    .unwrap();
}
