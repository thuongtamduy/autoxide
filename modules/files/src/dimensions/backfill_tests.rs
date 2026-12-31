//! Ảnh lưu từ trước được đo dần (cả hai database): mọi khách, cả trong thùng rác; mỗi file một lần; ảnh không đọc được không bị
//! đọc lại mãi; nơi lưu lỗi thì lượt sau làm lại.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::database::Database;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::storage::Storage as _;
use autoxide_testkit::{MemoryStorage, TestDatabase};
use uuid::Uuid;

use crate::entity::FileRow;
use crate::service::FileService;
use crate::testing::{no_limits, service_on, upload};
use crate::uploads::cleanup::Swept;
use crate::variants::render::tests::png;

async fn row(tenant: &TenantContext, id: Uuid) -> FileRow {
    let read = tenant.db().read_latest();
    read.find::<FileRow>().with_deleted().filter(FileRow::ID.eq(id)).one().await.unwrap().unwrap()
}

/// Dòng file như bản trước để lại: chưa đo.
async fn forget(tenant: &TenantContext) {
    let transaction = tenant.db().begin_write().await.unwrap();
    transaction
        .update::<FileRow>()
        .with_deleted()
        .set(FileRow::MEASURED, None::<bool>)
        .set(FileRow::WIDTH, None::<i64>)
        .set(FileRow::HEIGHT, None::<i64>)
        .exec()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

async fn sweep(files: &FileService, database: &Database) -> Swept {
    let tenants = crate::testing::tenants(database);
    files.sweep_unmeasured(&tenants, &autoxide_testkit::all_tenants(database)).await.unwrap()
}

fn sides(file: &FileRow) -> (Option<i64>, Option<i64>, Option<bool>) {
    (file.width, file.height, file.measured)
}

#[tokio::test]
async fn do_dan_anh_cu_moi_anh_mot_lan() {
    TestDatabase::run(async |test| {
        let storage = Arc::new(MemoryStorage::new());
        let (files, database) = service_on(test, no_limits(), storage.clone()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let image = png(60, 40, false);
        let live = upload(&files, &tenant, &ada, "a.png", "image/png", &image).await;
        // Đo ngay lúc tải lên: câu trả lời đầu tiên đã có kích thước, và phiên bản của file không đổi sau đó.
        assert_eq!(sides(&live), (Some(60), Some(40), Some(true)));
        assert_eq!(live.updated_at, live.created_at);
        let binned = upload(&files, &tenant, &ada, "b.png", "image/png", &image).await;
        files.delete(&tenant, &ada, binned.id).await.unwrap();
        let broken = upload(&files, &tenant, &ada, "c.png", "image/png", &image[..20]).await;
        assert_eq!(sides(&broken), (None, None, Some(true)));
        let text = upload(&files, &tenant, &ada, "d.txt", "text/plain", b"x").await;
        // Nội dung đã mất ở nơi lưu.
        let lost = upload(&files, &tenant, &ada, "e.png", "image/png", &image).await;
        files.store(&tenant).delete(&lost.storage_key()).await.unwrap();
        assert_eq!(sweep(&files, &database).await, Swept::default());

        forget(&tenant).await;
        // Khách không còn trong sổ: tính là lỗi, không cản khách khác.
        let gone = crate::testing::other_tenant(&database);
        let theirs = upload(&files, &gone, &ada, "f.png", "image/png", &image).await;
        forget(&gone).await;
        assert_eq!(sweep(&files, &database).await, Swept { done: 4, failed: 1 });
        for id in [live.id, binned.id] {
            let measured = row(&tenant, id).await;
            assert_eq!(sides(&measured), (Some(60), Some(40), Some(true)));
            // Câu trả lời về file đổi, nên `ETag` cũng đổi.
            assert!(measured.updated_at > live.updated_at);
        }
        for file in [&broken, &text, &lost] {
            let after = row(&tenant, file.id).await;
            assert_eq!(sides(&after), (None, None, Some(true)), "{}", file.name);
            assert_eq!(after.updated_at, file.updated_at, "{}", file.name);
        }
        assert_eq!(row(&gone, theirs.id).await.measured, None);
        // Lượt sau không còn gì của khách này.
        assert_eq!(sweep(&files, &database).await, Swept { done: 0, failed: 1 });
    })
    .await
    .unwrap();
}

/// Ảnh mà bản trước đã biết kích thước (job ảnh thu nhỏ ghi): giữ số đó, không đọc lại, không đổi phiên bản.
#[tokio::test]
async fn anh_da_biet_kich_thuoc_khong_doc_lai() {
    TestDatabase::run(async |test| {
        let storage = Arc::new(MemoryStorage::new());
        let (files, database) = service_on(test, no_limits(), storage.clone()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let file = upload(&files, &tenant, &ada, "a.png", "image/png", &png(60, 40, false)).await;
        files.store(&tenant).delete(&file.storage_key()).await.unwrap();
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction.update::<FileRow>().set(FileRow::MEASURED, None::<bool>).exec().await.unwrap();
        transaction.commit().await.unwrap();
        assert_eq!(sweep(&files, &database).await, Swept::default());
        assert_eq!(row(&tenant, file.id).await, file);
    })
    .await
    .unwrap();
}
