//! File module tự lưu khi mọi thứ không suôn sẻ (cả hai database): chạy đua, hạn mức dung lượng, quá hạn mà job dọn chưa chạy,
//! đánh dấu phải giữ đúng lúc dọn, nhiều file quá hạn cùng lúc.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering as Atomic};
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::entitlement::{
    Entitlements, EntitlementsHandle, Limit, TenantEntitlements, limit_exceeded,
};
use autoxide_kernel::unstable::storage::Storage as _;
use autoxide_testkit::{FakeTenantSettings, MemoryStorage, TestApp, TestDatabase};
use uuid::Uuid;

use super::{store, sweep, text};
use crate::api::{NewFile, RecordKey, Which};
use crate::entity::{AttachmentRow, FileRow, ShareLinkRow, VariantRow};
use crate::takedown::tests::{Fixture, article, owned_by};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0";

async fn listed(fx: &Fixture, record: &RecordKey) -> Vec<Uuid> {
    let page = PageRequest::first(50, Order::Asc);
    let page = fx.attachments().list(&fx.tenant, record, &page).await.unwrap();
    page.data.iter().map(|file| file.id).collect()
}

async fn rows(fx: &Fixture) -> Vec<FileRow> {
    let read = fx.tenant.db().read_latest();
    read.find::<FileRow>().with_deleted().all().await.unwrap()
}

/// Cùng khoá sau hạn tự xoá mà job dọn chưa chạy (bản xuất định kỳ): file mới được lưu, file cũ mất. Bản ghi phải giữ file cũ thì
/// nó vẫn là file của khoá. Từ lúc tới hạn file không còn công khai.
#[tokio::test]
async fn qua_han_thi_khoa_dung_lai_duoc_va_thoi_cong_khai() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let post = article("1");
        let soon = Timestamp::now() + Duration::from_hours(1);
        let old = store(&fx, &post, text("export", "old").delete_after(soon)).await.unwrap();
        let kept = store(&fx, &post, text("kept", "old").delete_after(soon)).await.unwrap();
        fx.blog.keep(&fx.tenant, Actor::system(), &post, Which::Only(&[kept])).await.unwrap();
        let boss = Principal::with_all_permissions(Uuid::now_v7());
        for id in [old, kept] {
            fx.files.publish(&fx.tenant, &boss, id).await.unwrap();
        }
        assert_eq!(fx.files.public_now(&fx.tenant, &[old, kept]).await.unwrap().len(), 2);
        test.clock().advance(Duration::from_mins(61));
        assert!(fx.files.public_now(&fx.tenant, &[old, kept]).await.unwrap().is_empty());

        let until = Timestamp::now() + Duration::from_hours(24);
        let new = store(&fx, &post, text("export", "new").delete_after(until)).await.unwrap();
        assert_ne!(new, old);
        assert_eq!(store(&fx, &post, text("kept", "new")).await.unwrap(), kept);
        assert_eq!(sweep(&fx).await, 0);
        assert_eq!(listed(&fx, &post).await, [kept, new]);
        assert_eq!(store(&fx, &post, text("export", "again")).await.unwrap(), new);
        assert_eq!(fx.files.storage().keys().await.unwrap().len(), 2);
    })
    .await
    .unwrap();
}

/// Nhiều hơn một trang file quá hạn, kể cả khi mở đầu là cả trang file phải giữ; link chia sẻ và ảnh thu nhỏ mất cùng file.
#[tokio::test]
async fn don_het_moi_trang_va_moi_thu_cua_file() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let post = article("1");
        let soon = Timestamp::now() + Duration::from_hours(1);
        let first = store(&fx, &post, text("first", "x").delete_after(soon)).await.unwrap();
        let sample = fx.row(first).await;
        let now = Timestamp::now();
        let (mut files, mut links) = (Vec::new(), Vec::new());
        for index in 0..230 {
            let id = Uuid::now_v7();
            files.push(FileRow { id, ..sample.clone() });
            links.push(AttachmentRow {
                tenant_id: sample.tenant_id,
                record: post.as_str().to_owned(),
                file_id: id,
                created_at: now,
                hidden: None,
                kept: (index < 120).then_some(true),
                borrowed: None,
                lent_elsewhere: None,
                stored_key: None,
            });
        }
        let last = files[229].id;
        let share = ShareLinkRow {
            tenant_id: sample.tenant_id,
            id: Uuid::now_v7(),
            file_id: last,
            token_hash: "hash".to_owned(),
            created_by: fx.ada.user_id(),
            created_at: now,
            expires_at: now,
            max_downloads: None,
            downloads: 0,
            last_download_at: None,
            revoked_at: None,
            revoked_by: None,
        };
        let thumbnail = VariantRow {
            tenant_id: sample.tenant_id,
            id: Uuid::now_v7(),
            file_id: last,
            size: 64,
            content_type: "image/jpeg".to_owned(),
            bytes: 3,
            width: 64,
            height: 64,
            sha256: "0".repeat(64),
            created_at: now,
        };
        let content: ByteStream =
            Box::pin(futures_util::stream::iter([Ok(bytes::Bytes::from_static(b"jpg"))]));
        fx.files.store(&fx.tenant).put(&thumbnail.storage_key(), content).await.unwrap();
        let write = fx.tenant.db().begin_write().await.unwrap();
        write.insert_many(files).exec().await.unwrap();
        write.insert_many(links).exec().await.unwrap();
        write.insert(share).exec().await.unwrap();
        write.insert(thumbnail).exec().await.unwrap();
        write.commit().await.unwrap();

        test.clock().advance(Duration::from_hours(2));
        assert_eq!(sweep(&fx).await, 111);
        assert_eq!(rows(&fx).await.len(), 120);
        let read = fx.tenant.db().read_latest();
        assert!(read.find::<ShareLinkRow>().all().await.unwrap().is_empty());
        assert!(read.find::<VariantRow>().all().await.unwrap().is_empty());
        assert_eq!(fx.files.storage().keys().await.unwrap(), Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Giới hạn riêng của khách áp cho file của module; ảnh được xếp hàng dựng ảnh thu nhỏ như ảnh tải lên.
#[tokio::test]
async fn gioi_han_cua_khach_va_anh_thu_nho() {
    TestDatabase::run(async |test| {
        let (mut files, database) =
            crate::testing::service(test, crate::testing::no_limits()).await;
        let service = Arc::get_mut(&mut files).unwrap();
        let settings = FakeTenantSettings::default();
        settings.set(
            autoxide_kernel::unstable::tenancy::DEFAULT_TENANT,
            crate::tenant_limits::MAX_BYTES.name(),
            "40",
        );
        service.settings = Some(Arc::new(settings));
        let blog = owned_by(&files, "blog");
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        let ada = crate::takedown::tests::uploader();
        let fx = Fixture { files, database, tenant, ada, blog };
        let post = article("1");
        let error = store(&fx, &post, text("k", &"x".repeat(41))).await.unwrap_err();
        assert_eq!(error.fields()[0].code, "out_of_range");
        let picture = NewFile::new("png", "a.png", "image/png", PNG);
        store(&fx, &post, picture).await.unwrap();
        let sql = format!(
            "SELECT COUNT(*) FROM files_jobs WHERE kind = '{}'",
            crate::variants::MAKE_VARIANTS
        );
        use autoxide_kernel::unstable::db::SqlQueries as _;
        let jobs = autoxide_testkit::all_tenants(&fx.database);
        let queued = jobs.read_latest().sql(&sql).all::<(i64,)>().await.unwrap();
        assert_eq!(queued, [(1,)]);
    })
    .await
    .unwrap();
}

/// Nơi lưu chờ ở `put` tới khi được thả.
struct Slow {
    inner: MemoryStorage,
    hold: AtomicBool,
    waiting: tokio::sync::Notify,
    go: tokio::sync::Notify,
}

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::storage::Storage for Slow {
    async fn put(&self, key: &str, content: ByteStream) -> Result<u64, Error> {
        let size = self.inner.put(key, content).await?;
        if self.hold.swap(false, Atomic::SeqCst) {
            self.waiting.notify_one();
            self.go.notified().await;
        }
        Ok(size)
    }

    async fn get(
        &self,
        key: &str,
    ) -> Result<Option<autoxide_kernel::unstable::storage::StoredFile>, Error> {
        self.inner.get(key).await
    }

    async fn delete(&self, key: &str) -> Result<(), Error> {
        self.inner.delete(key).await
    }

    async fn keys(&self) -> Result<Vec<String>, Error> {
        self.inner.keys().await
    }
}

async fn slow(test: &TestDatabase) -> (Fixture, Arc<Slow>) {
    let storage = Arc::new(Slow {
        inner: MemoryStorage::new(),
        hold: AtomicBool::new(false),
        waiting: tokio::sync::Notify::new(),
        go: tokio::sync::Notify::new(),
    });
    let (files, database) =
        crate::testing::service_on(test, crate::testing::no_limits(), storage.clone()).await;
    let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
    let blog = owned_by(&files, "blog");
    let fx = Fixture { files, database, tenant, ada: crate::takedown::tests::uploader(), blog };
    (fx, storage)
}

/// Lần gọi thứ hai xong trước khi lần đầu ghi dòng: người thua phải bỏ nội dung của mình và trả file kia, và nội dung của
/// người thắng còn nguyên. Job mồ côi chạy giữa lúc đó không xoá nội dung đang lưu.
#[tokio::test]
async fn nguoi_goi_sau_thua_thi_don_sach() {
    TestDatabase::run(async |test| {
        let (fx, storage) = slow(test).await;
        let post = article("1");
        storage.hold.store(true, Atomic::SeqCst);
        let (first, second) = tokio::join!(store(&fx, &post, text("k", "first")), async {
            storage.waiting.notified().await;
            let tenants = crate::testing::tenants(&fx.database);
            let cleaned = fx.files.clean_orphans(&tenants, Timestamp::now()).await.unwrap();
            assert_eq!(cleaned, 0);
            let second = store(&fx, &post, text("k", "second!")).await;
            storage.go.notify_one();
            second
        });
        assert_eq!(first.unwrap(), second.unwrap());
        assert_eq!(rows(&fx).await.len(), 1);
        assert_eq!(storage.inner.keys().await.unwrap().len(), 1);
    })
    .await
    .unwrap();
}

/// Sổ hạn mức có trần: chỗ đang giữ theo mã, và mã đã xác nhận.
#[derive(Default)]
struct Ledger {
    held: Mutex<BTreeMap<String, i64>>,
    confirmed: Mutex<BTreeSet<String>>,
    cap: i64,
}

#[autoxide_kernel::async_trait]
impl Entitlements for Ledger {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        Ok(Arc::default())
    }

    async fn reserve(
        &self,
        _: TenantId,
        limit: &Limit,
        amount: i64,
        of: &str,
    ) -> Result<(), Error> {
        let mut held = self.held.lock().unwrap();
        let used = held.values().sum::<i64>();
        if used + amount > self.cap {
            return Err(limit_exceeded(limit.key(), used, self.cap));
        }
        held.insert(of.to_owned(), amount);
        Ok(())
    }

    async fn confirm(&self, _: TenantId, _: &Limit, of: &str) -> Result<(), Error> {
        self.confirmed.lock().unwrap().insert(of.to_owned());
        Ok(())
    }

    async fn release(&self, _: TenantId, _: &Limit, of: &str) -> Result<(), Error> {
        self.held.lock().unwrap().remove(of);
        Ok(())
    }

    async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
}

struct Probe(Arc<Mutex<Option<EntitlementsHandle>>>);

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest::new("probe", "Test module.")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.0.lock().unwrap() = Some(context.kernel()?);
        Ok(())
    }
}

/// Hạn mức thật của `store`: giữ chỗ và xác nhận, quá trần thì không để lại gì, người thua và file quá hạn trả chỗ.
#[tokio::test]
async fn han_muc_dung_luong() {
    TestDatabase::run(async |test| {
        let ledger = Arc::new(Ledger { cap: 12, ..Ledger::default() });
        let handle = Arc::new(Mutex::new(None));
        let _app = TestApp::builder(test)
            .provide::<dyn Entitlements>(ledger.clone())
            .module(Probe(handle.clone()))
            .build()
            .await
            .unwrap();
        let (mut fx, storage) = slow(test).await;
        let mut files =
            crate::testing::service_on(test, crate::testing::no_limits(), storage.clone()).await.0;
        Arc::get_mut(&mut files).unwrap().entitlements = handle.lock().unwrap().take().unwrap();
        fx.blog = owned_by(&files, "blog");
        fx.files = files;
        // Khách mặc định thì kernel không hỏi gói.
        fx.tenant = crate::testing::other_tenant(&fx.database);
        let post = article("1");
        let soon = Timestamp::now() + Duration::from_hours(1);
        let first = store(&fx, &post, text("a", "12345").delete_after(soon)).await.unwrap();
        assert_eq!(ledger.held.lock().unwrap().values().sum::<i64>(), 5);
        assert_eq!(ledger.confirmed.lock().unwrap().len(), 1);
        let full = store(&fx, &post, text("b", "12345678")).await.unwrap_err();
        assert_eq!(full.code(), "limit_exceeded");
        assert_eq!((rows(&fx).await.len(), storage.inner.keys().await.unwrap().len()), (1, 1));

        // Hai lần gọi chồng nhau, cùng khoá: người thua trả chỗ.
        storage.hold.store(true, Atomic::SeqCst);
        let (one, two) = tokio::join!(store(&fx, &post, text("c", "123")), async {
            storage.waiting.notified().await;
            let two = store(&fx, &post, text("c", "123")).await;
            storage.go.notify_one();
            two
        });
        assert_eq!(one.unwrap(), two.unwrap());
        assert_eq!(ledger.held.lock().unwrap().values().sum::<i64>(), 8);

        test.clock().advance(Duration::from_hours(2));
        assert!(fx.files.expire(&fx.tenant, first, Timestamp::now()).await.unwrap());
        assert_eq!(ledger.held.lock().unwrap().values().sum::<i64>(), 3);
    })
    .await
    .unwrap();
}

/// Module đang đánh dấu phải giữ (đã khoá dòng file, chưa commit) thì job dọn phải chờ rồi thấy dấu.
#[tokio::test]
async fn don_cho_lenh_giu_dang_do() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let post = article("1");
        let soon = Timestamp::now() + Duration::from_mins(1);
        let id = store(&fx, &post, text("k", "x").delete_after(soon)).await.unwrap();
        test.clock().advance(Duration::from_mins(2));
        let keeping = fx.tenant.db().begin_write().await.unwrap();
        keeping.find::<FileRow>().filter(FileRow::ID.eq(id)).for_update().one().await.unwrap();
        keeping
            .update::<AttachmentRow>()
            .set(AttachmentRow::KEPT, Some(true))
            .filter(AttachmentRow::FILE_ID.eq(id))
            .exec()
            .await
            .unwrap();
        let (removed, _) = tokio::join!(sweep(&fx), async {
            tokio::time::sleep(std::time::Duration::from_millis(700)).await;
            keeping.commit().await.unwrap();
        });
        assert_eq!((removed, rows(&fx).await.len()), (0, 1), "a kept file was deleted");
    })
    .await
    .unwrap();
}
