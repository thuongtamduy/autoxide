//! Ảnh lưu từ trước được đo dần (cả hai database): mọi khách, cả trong thùng rác; mỗi file một lần; ảnh không đọc được không bị
//! đọc lại mãi; nơi lưu lỗi thì lượt sau làm lại.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use autoxide_kernel::access::Principal;
use autoxide_kernel::database::Database;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::storage::{Storage, StoredFile};
use autoxide_testkit::{MemoryStorage, TestDatabase};
use futures_util::StreamExt as _;
use uuid::Uuid;

use super::Limits;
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

/// Ảnh mà bản trước đã biết kích thước (job ảnh thu nhỏ ghi): giữ số đó, không đọc lại; phiên bản đổi một lần, vì bản trước
/// không trả số đó ra.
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
        let after = row(&tenant, file.id).await;
        assert!(after.updated_at > file.updated_at);
        assert_eq!(after, FileRow { updated_at: after.updated_at, ..file });
        assert_eq!(sweep(&files, &database).await, Swept::default());
        assert_eq!(row(&tenant, after.id).await, after);
    })
    .await
    .unwrap();
}

/// Thứ không bao giờ đọc được nằm đầu hàng (khách không còn trong sổ, nội dung chỉ còn một phần): không ăn vào trần của ảnh phía sau.
#[tokio::test]
async fn thu_hong_dau_hang_khong_chan_anh_phia_sau() {
    TestDatabase::run(async |test| {
        let storage = Arc::new(MemoryStorage::new());
        let (files, database) = service_on(test, no_limits(), storage.clone()).await;
        let tenant = TenantContext::default_on(database.clone());
        let gone = crate::testing::other_tenant(&database);
        let ada = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let image = png(60, 40, false);
        for _ in 0..5 {
            upload(&files, &gone, &ada, "gone.png", "image/png", &image).await;
        }
        let mut cut = Vec::new();
        for _ in 0..3 {
            let file = upload(&files, &tenant, &ada, "cut.png", "image/png", &image).await;
            let part = futures_util::stream::iter([Ok(image[..10].to_vec().into())]).boxed();
            files.store(&tenant).put(&file.storage_key(), part).await.unwrap();
            cut.push(file.id);
        }
        let mut whole = Vec::new();
        for _ in 0..3 {
            whole.push(upload(&files, &tenant, &ada, "a.png", "image/png", &image).await.id);
        }
        forget(&gone).await;
        forget(&tenant).await;
        let limits = Limits { batch: 2, images: 4, failures: 2, time: Duration::from_secs(60) };
        let run = async |limits| {
            let tenants = crate::testing::tenants(&database);
            let all = autoxide_testkit::all_tenants(&database);
            files.sweep_unmeasured_within(&tenants, &all, limits).await.unwrap()
        };
        // Hết giờ: dừng sau lô đầu.
        let none = Limits { time: Duration::ZERO, ..limits };
        assert_eq!(run(none).await, Swept { done: 0, failed: 1 });
        // Khách không mở được: một lỗi dù có nhiều lô. Trần 4 ảnh chỉ tính ảnh đã đọc: 3 ảnh cụt và ảnh đầu tiên còn nguyên.
        assert_eq!(run(limits).await, Swept { done: 4, failed: 1 });
        for id in cut {
            assert_eq!(sides(&row(&tenant, id).await), (None, None, Some(true)));
        }
        assert_eq!(row(&tenant, whole[0]).await.width, Some(60));
        assert_eq!(row(&tenant, whole[1]).await.measured, None);
        assert_eq!(run(limits).await, Swept { done: 2, failed: 1 });
        assert_eq!(row(&tenant, whole[2]).await.width, Some(60));
    })
    .await
    .unwrap();
}

/// Nơi lưu không trả lời: lượt dừng sau vài lỗi liền nhau, không đánh dấu ảnh nào; có lại thì lượt sau đọc được.
#[tokio::test]
async fn noi_luu_hong_thi_dung_som() {
    TestDatabase::run(async |test| {
        let memory = Arc::new(MemoryStorage::new());
        let place = Arc::new(Down { inner: memory, down: AtomicBool::new(false) });
        let (files, database) = service_on(test, no_limits(), place.clone()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let mut ids = Vec::new();
        for _ in 0..4 {
            let image = png(60, 40, false);
            ids.push(upload(&files, &tenant, &ada, "a.png", "image/png", &image).await.id);
        }
        forget(&tenant).await;
        place.down.store(true, Ordering::SeqCst);
        let limits = Limits { batch: 10, images: 10, failures: 2, time: Duration::from_secs(60) };
        let run = async || {
            let tenants = crate::testing::tenants(&database);
            let all = autoxide_testkit::all_tenants(&database);
            files.sweep_unmeasured_within(&tenants, &all, limits).await.unwrap()
        };
        assert_eq!(run().await, Swept { done: 0, failed: 2 });
        for id in &ids {
            assert_eq!(row(&tenant, *id).await.measured, None);
        }
        place.down.store(false, Ordering::SeqCst);
        assert_eq!(run().await, Swept { done: 4, failed: 0 });
    })
    .await
    .unwrap();
}

/// Nơi lưu tắt được.
struct Down {
    inner: Arc<MemoryStorage>,
    down: AtomicBool,
}

#[autoxide_kernel::async_trait]
impl Storage for Down {
    async fn put(&self, key: &str, content: ByteStream) -> Result<u64, Error> {
        self.inner.put(key, content).await
    }

    async fn get(&self, key: &str) -> Result<Option<StoredFile>, Error> {
        if self.down.load(Ordering::SeqCst) {
            return Err(Error::internal("the storage is down"));
        }
        self.inner.get(key).await
    }

    async fn delete(&self, key: &str) -> Result<(), Error> {
        self.inner.delete(key).await
    }

    async fn keys(&self) -> Result<Vec<String>, Error> {
        self.inner.keys().await
    }
}
