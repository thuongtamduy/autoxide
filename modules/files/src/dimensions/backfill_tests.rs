//! Ảnh lưu từ trước được đo dần (cả hai database): mọi khách, cả trong thùng rác; mỗi file một lần; ảnh không đọc được không bị
//! đọc lại mãi; nơi lưu lỗi thì lượt sau làm lại.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use autoxide_kernel::access::Principal;
use autoxide_kernel::database::Database;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::storage::{Storage, StoredFile};
use autoxide_testkit::{MemoryStorage, TestDatabase};
use futures_util::StreamExt as _;
use uuid::Uuid;

use super::{AGAIN, LIMITS, Limits};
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
    sweep_at(files, database, Timestamp::now(), LIMITS).await
}

async fn sweep_at(
    files: &FileService,
    database: &Database,
    now: Timestamp,
    limits: Limits,
) -> Swept {
    let tenants = crate::testing::tenants(database);
    let all = autoxide_testkit::all_tenants(database);
    files.sweep_unmeasured_within(&tenants, &all, Instant::now(), now, limits).await.unwrap()
}

/// Lúc ảnh đọc lỗi ở lượt này tới giờ thử lại.
fn next_day() -> Timestamp {
    Timestamp::now() + AGAIN + autoxide_kernel::time::Duration::from_mins(1)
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
        assert_eq!(sweep(&files, &database).await, Swept { done: 3, failed: 2 });
        for id in [live.id, binned.id] {
            let measured = row(&tenant, id).await;
            assert_eq!(sides(&measured), (Some(60), Some(40), Some(true)));
            // Câu trả lời về file đổi, nên `ETag` cũng đổi.
            assert!(measured.updated_at > live.updated_at);
        }
        for file in [&broken, &text] {
            let after = row(&tenant, file.id).await;
            assert_eq!(sides(&after), (None, None, Some(true)), "{}", file.name);
            assert_eq!(after.updated_at, file.updated_at, "{}", file.name);
        }
        assert_eq!(row(&gone, theirs.id).await.measured, None);
        // Nơi lưu trả lời "không có file": không kết luận gì, thử lại sau một ngày; có lại thì đọc được.
        let missing = row(&tenant, lost.id).await;
        assert_eq!(sides(&missing), (None, None, Some(false)));
        assert_eq!(missing.updated_at, lost.updated_at);
        assert_eq!(sweep(&files, &database).await, Swept { done: 0, failed: 1 });
        let content = futures_util::stream::iter([Ok(image.clone().into())]).boxed();
        files.store(&tenant).put(&lost.storage_key(), content).await.unwrap();
        let later = sweep_at(&files, &database, next_day(), LIMITS).await;
        assert_eq!(later, Swept { done: 1, failed: 1 });
        let found = row(&tenant, lost.id).await;
        assert_eq!(sides(&found), (Some(60), Some(40), Some(true)));
        assert_eq!(found.measure_again_at, None);
        assert!(found.updated_at > lost.updated_at);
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

/// Khách không còn trong sổ, có nhiều ảnh hơn mọi trần, nằm đầu cả hai hàng: một lỗi mỗi lượt, không ăn vào trần của ảnh phía sau.
#[tokio::test]
async fn khach_khong_mo_duoc_khong_chan_khach_khac() {
    TestDatabase::run(async |test| {
        let place = Arc::new(Faulty::default());
        let (files, database) = service_on(test, no_limits(), place.clone()).await;
        let tenant = TenantContext::default_on(database.clone());
        let gone = crate::testing::other_tenant(&database);
        let ada = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let image = png(60, 40, false);
        for _ in 0..5 {
            upload(&files, &gone, &ada, "gone.png", "image/png", &image).await;
        }
        let mut ours = Vec::new();
        for _ in 0..3 {
            ours.push(upload(&files, &tenant, &ada, "a.png", "image/png", &image).await.id);
        }
        forget(&gone).await;
        forget(&tenant).await;
        let limits = Limits { batch: 2, images: 2, failures: 2, ..LIMITS };
        let now = Timestamp::now();
        // Đã quá giờ khi các phần dọn trước xong: để lượt sau.
        let none = Limits { time: Duration::ZERO, ..limits };
        assert_eq!(sweep_at(&files, &database, now, none).await, Swept::default());
        assert_eq!(sweep_at(&files, &database, now, limits).await, Swept { done: 2, failed: 1 });
        assert_eq!(sweep_at(&files, &database, now, limits).await, Swept { done: 1, failed: 1 });
        for id in &ours {
            assert_eq!(row(&tenant, *id).await.width, Some(60));
        }
        // Hàng thử lại: ảnh của khách không mở được chờ lâu hơn nên đứng trước.
        for (tenant, at) in [(&gone, now - AGAIN), (&tenant, now)] {
            forget(tenant).await;
            let transaction = tenant.db().begin_write().await.unwrap();
            let update = transaction.update::<FileRow>().set(FileRow::MEASURED, Some(false));
            update.set(FileRow::MEASURE_AGAIN_AT, Some(at)).exec().await.unwrap();
            transaction.commit().await.unwrap();
        }
        assert_eq!(sweep_at(&files, &database, now, limits).await, Swept { done: 2, failed: 1 });
        assert_eq!(sweep_at(&files, &database, now, limits).await, Swept { done: 1, failed: 1 });
        for id in ours {
            assert_eq!(row(&tenant, id).await.width, Some(60));
        }
    })
    .await
    .unwrap();
}

/// Nơi lưu báo lỗi, báo "không có file" (ổ đĩa chưa gắn), hay treo, trong khi ảnh tải lên lúc đó vẫn đọc được: không ảnh cũ nào bị
/// kết luận là không có kích thước; nơi lưu có lại thì đọc được hết.
#[tokio::test]
async fn noi_luu_hong_tam_khong_mat_kich_thuoc() {
    TestDatabase::run(async |test| {
        let place = Arc::new(Faulty::default());
        let (files, database) = service_on(test, no_limits(), place.clone()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let image = png(60, 40, false);
        let limits = Limits { one: Duration::from_millis(200), ..LIMITS };
        for fault in [Fault::Error, Fault::Missing, Fault::Hangs] {
            let mut old = Vec::new();
            for _ in 0..3 {
                old.push(upload(&files, &tenant, &ada, "a.png", "image/png", &image).await);
            }
            forget(&tenant).await;
            place.fail(fault, &old);
            let new = upload(&files, &tenant, &ada, "new.png", "image/png", &image).await;
            assert_eq!(new.width, Some(60), "{fault:?}");
            let (now, later) = (Timestamp::now(), next_day());
            let swept = sweep_at(&files, &database, now, limits).await;
            assert_eq!(swept.failed, 3, "{fault:?}");
            for file in &old {
                let after = row(&tenant, file.id).await;
                assert_eq!(sides(&after), (None, None, Some(false)), "{fault:?}");
                assert!(after.measure_again_at > Some(now), "{fault:?}");
            }
            // Chưa tới giờ: không đọc lại. Tới giờ mà vẫn hỏng: lùi thêm một ngày.
            assert_eq!(sweep_at(&files, &database, now, limits).await, Swept::default());
            let swept = sweep_at(&files, &database, later, limits).await;
            assert_eq!(swept, Swept { done: 0, failed: 3 }, "{fault:?}");
            assert!(row(&tenant, old[0].id).await.measure_again_at > Some(later));
            place.fail(fault, &[]);
            let swept = sweep_at(&files, &database, later + AGAIN + AGAIN, limits).await;
            assert_eq!(swept, Swept { done: 3, failed: 0 }, "{fault:?}");
            for file in &old {
                let after = row(&tenant, file.id).await;
                assert_eq!(sides(&after), (Some(60), Some(40), Some(true)), "{fault:?}");
            }
        }
    })
    .await
    .unwrap();
}

/// Ảnh không bao giờ đọc được đứng đầu hàng, nhiều hơn trần lỗi của một lượt: lượt sau đi tiếp ở ảnh đứng sau chúng.
#[tokio::test]
async fn anh_hong_khong_giu_cho_dau_hang() {
    TestDatabase::run(async |test| {
        let place = Arc::new(Faulty::default());
        let (files, database) = service_on(test, no_limits(), place.clone()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let image = png(60, 40, false);
        let mut old = Vec::new();
        for _ in 0..7 {
            old.push(upload(&files, &tenant, &ada, "a.png", "image/png", &image).await);
        }
        forget(&tenant).await;
        place.fail(Fault::Error, &old[..5]);
        let limits = Limits { batch: 2, failures: 2, ..LIMITS };
        let now = Timestamp::now();
        for expected in [(0, 2), (0, 2), (2, 1), (0, 0)] {
            let swept = sweep_at(&files, &database, now, limits).await;
            assert_eq!((swept.done, swept.failed), expected);
        }
        // Tới giờ thử lại: hàng thứ hai cũng đi tiếp, ai chờ lâu hơn đi trước.
        let later = next_day();
        place.fail(Fault::Error, &old[..4]);
        for expected in [(0, 2), (0, 2), (1, 0), (0, 0)] {
            let swept = sweep_at(&files, &database, later, limits).await;
            assert_eq!((swept.done, swept.failed), expected);
        }
        for (index, file) in old.iter().enumerate() {
            let side = (index >= 4).then_some(60);
            assert_eq!(row(&tenant, file.id).await.width, side, "{index}");
        }
    })
    .await
    .unwrap();
}

#[derive(Debug, Clone, Copy)]
enum Fault {
    Error,
    Missing,
    Hangs,
}

/// Nơi lưu không đọc được những khoá `lost`.
#[derive(Default)]
struct Faulty {
    inner: MemoryStorage,
    lost: Mutex<Option<(Fault, Vec<String>)>>,
}

impl Faulty {
    fn fail(&self, fault: Fault, files: &[FileRow]) {
        let keys = files.iter().map(|file| file.storage_key().to_string()).collect();
        *self.lost.lock().unwrap() = Some((fault, keys));
    }
}

#[autoxide_kernel::async_trait]
impl Storage for Faulty {
    async fn put(&self, key: &str, content: ByteStream) -> Result<u64, Error> {
        self.inner.put(key, content).await
    }

    async fn get(&self, key: &str) -> Result<Option<StoredFile>, Error> {
        // Khoá ở nơi lưu mang thêm phần đầu của khách.
        let lost = self.lost.lock().unwrap().clone();
        let fault = lost.filter(|(_, keys)| keys.iter().any(|lost| key.ends_with(lost.as_str())));
        let fault = fault.map(|(fault, _)| fault);
        match fault {
            None => self.inner.get(key).await,
            Some(Fault::Error) => Err(Error::internal("the storage is down")),
            Some(Fault::Missing) => Ok(None),
            Some(Fault::Hangs) => std::future::pending().await,
        }
    }

    async fn delete(&self, key: &str) -> Result<(), Error> {
        self.inner.delete(key).await
    }

    async fn keys(&self) -> Result<Vec<String>, Error> {
        self.inner.keys().await
    }
}
