//! File module tự lưu khi mọi thứ không suôn sẻ (cả hai database): chạy đua, hạn mức dung lượng, quá hạn mà job dọn chưa chạy,
//! đánh dấu phải giữ đúng lúc dọn, nhiều file quá hạn cùng lúc.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering as Atomic};
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::db::trash::Purge;
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::event::{Actor, Delivered, EventHandler as _};
use autoxide_kernel::module::{Later, Manifest, Module, StartContext};
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::privacy::PersonalData as _;
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::accounts::AccountPresence;
use autoxide_kernel::unstable::entitlement::{
    Entitlements, EntitlementsHandle, Limit, TenantEntitlements, limit_exceeded,
};
use autoxide_kernel::unstable::storage::Storage as _;
use autoxide_testkit::{FakeTenantSettings, MemoryStorage, TestApp, TestDatabase};
use uuid::Uuid;

use super::{Broken, Says, store, sweep, text};
use crate::api::{NewFile, RecordKey, ScanVerdict, Which};
use crate::entity::{AttachmentRow, FileRow, ShareLinkRow, VariantRow};
use crate::scan::bulk::RescanFilesJob;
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

        let refused = fx.files.publish(&fx.tenant, &boss, old).await.err().unwrap();
        assert_eq!(refused.code(), "files.file_not_found");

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
        let tenant = TenantContext::default_on(database.clone());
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
    let tenant = TenantContext::default_on(database.clone());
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

async fn exists(fx: &Fixture, id: Uuid) -> bool {
    rows(fx).await.iter().any(|file| file.id == id)
}

/// nhiều lần gọi chồng nhau, cùng khoá, sau hạn tự xoá: mọi lần gọi phải nhận ID của file CÒN đó.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn goi_chong_nhau_sau_han() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let post = article("1");
        let soon = Timestamp::now() + Duration::from_hours(1);
        let old = store(&fx, &post, text("export", "old").delete_after(soon)).await.unwrap();
        test.clock().advance(Duration::from_hours(2));
        let calls = (0..6).map(|_| store(&fx, &post, text("export", "new")));
        let ids: Vec<Uuid> =
            futures_util::future::join_all(calls).await.into_iter().map(Result::unwrap).collect();
        let there: Vec<bool> = {
            let kept = rows(&fx).await;
            ids.iter().map(|id| kept.iter().any(|row| row.id == *id)).collect()
        };
        assert!(there.iter().all(|one| *one), "old {old}, given {ids:?}, there {there:?}");
    })
    .await
    .unwrap();
}

/// lượt dọn chạy đúng lúc `store` gọi lại sau hạn: `Ok` thì file phải còn đó.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn don_dung_luc_goi_lai() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let mut lost = 0;
        for round in 0..12 {
            let post = article(&round.to_string());
            let soon = Timestamp::now() + Duration::from_hours(1);
            store(&fx, &post, text("export", "old").delete_after(soon)).await.unwrap();
            test.clock().advance(Duration::from_hours(2));
            let (stored, _) = tokio::join!(store(&fx, &post, text("export", "new")), sweep(&fx));
            if !exists(&fx, stored.unwrap()).await {
                lost += 1;
            }
        }
        assert_eq!(lost, 0, "Ok nhưng không file nào được lưu");
    })
    .await
    .unwrap();
}

/// hai file cùng khoá trên bản ghi dùng chung (sau một lượt gộp), cả hai quá hạn: gọi lại phải lưu file mới.
#[tokio::test]
async fn hai_file_cung_khoa_deu_qua_han() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let (post, other) = (article("1"), article("2"));
        let soon = Timestamp::now() + Duration::from_hours(1);
        store(&fx, &post, text("export", "a").delete_after(soon)).await.unwrap();
        let twin = store(&fx, &other, text("export", "b").delete_after(soon)).await.unwrap();
        let write = fx.tenant.db().begin_write().await.unwrap();
        write
            .update::<AttachmentRow>()
            .set(AttachmentRow::RECORD, post.as_str().to_owned())
            .filter(AttachmentRow::FILE_ID.eq(twin))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        test.clock().advance(Duration::from_hours(2));
        let until = Timestamp::now() + Duration::from_hours(24);
        let new = store(&fx, &post, text("export", "new").delete_after(until)).await.unwrap();
        sweep(&fx).await;
        assert!(exists(&fx, new).await, "store trả file {new} (twin {twin}) rồi lượt dọn xoá nó");
    })
    .await
    .unwrap();
}

/// khách đã gộp đi / đã xoá (context mở từ sổ): `store` không được nói đã lưu.
#[tokio::test]
async fn khach_khong_con() {
    use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let mut seen = Vec::new();
        for status in [TenantStatus::Merged, TenantStatus::Deleted, TenantStatus::Suspended] {
            let tenant = TenantContext::new(
                TenantId::from_uuid(Uuid::now_v7()),
                "gone",
                "Gone",
                status,
                MAIN_PLACEMENT,
                fx.database.clone(),
            );
            let stored =
                fx.blog.store(&tenant, Actor::system(), &article("1"), text("k", "x")).await;
            seen.push((status, stored.map(|_| ()).map_err(|error| error.code().to_owned())));
        }
        let gone = || Err("tenant_not_found".to_owned());
        assert_eq!([&seen[0].1, &seen[1].1, &seen[2].1], [&gone(), &gone(), &Ok(())]);
    })
    .await
    .unwrap();
}

/// Người thắng lưu file có hạn trong lúc nội dung của ta đang ghi, rồi quá hạn: `store` của ta trả file nào?
#[tokio::test]
async fn nguoi_thang_da_qua_han() {
    TestDatabase::run(async |test| {
        let (fx, storage) = slow(test).await;
        let post = article("1");
        storage.hold.store(true, Atomic::SeqCst);
        let (first, second) = tokio::join!(store(&fx, &post, text("k", "first")), async {
            storage.waiting.notified().await;
            let soon = Timestamp::now() + Duration::from_mins(1);
            let second = store(&fx, &post, text("k", "second").delete_after(soon)).await;
            test.clock().advance(Duration::from_mins(2));
            storage.go.notify_one();
            second
        });
        let (first, second) = (first.unwrap(), second.unwrap());
        sweep(&fx).await;
        assert!(exists(&fx, first).await, "store (không hạn) trả {first}, người thắng {second}");
    })
    .await
    .unwrap();
}

/// Hạn của CHÍNH file mới qua trong lúc ghi nội dung.
#[tokio::test]
async fn han_cua_chinh_minh() {
    TestDatabase::run(async |test| {
        let (fx, storage) = slow(test).await;
        let post = article("1");
        storage.hold.store(true, Atomic::SeqCst);
        let soon = Timestamp::now() + Duration::from_mins(1);
        let (first, ()) =
            tokio::join!(store(&fx, &post, text("k", "a").delete_after(soon)), async {
                storage.waiting.notified().await;
                test.clock().advance(Duration::from_mins(2));
                storage.go.notify_one();
            });
        assert_eq!(first.unwrap_err().fields()[0].field, "delete_after");
        assert!(rows(&fx).await.is_empty());
        assert!(storage.inner.keys().await.unwrap().is_empty());
    })
    .await
    .unwrap();
}

async fn delete_account(fx: &Fixture, user: Uuid) -> Result<(), Error> {
    let name = autoxide_kernel::privacy::USER_DELETED.to_owned();
    let body = serde_json::json!({"before": {"id": user}});
    fx.files.handle(&Delivered::new(fx.tenant.clone(), "auth", name, body)).await
}

/// File module tự lưu trên bản ghi mang ID một người, khi tài khoản người đó bị xoá: mất hẳn cả dòng, nội dung, dù bản ghi ấy "phải
/// giữ", dù đang nằm trong thùng rác, dù có bài mượn; không event nào nêu tên file. Chỉ bản ghi khác được giao file giữ được nó, và
/// file người khác tải lên thì vẫn là của họ.
#[tokio::test]
async fn file_ve_nguoi_da_xoa_tai_khoan_mat_han() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let gone = Uuid::now_v7();
        let about = RecordKey::new("blog.author", gone).unwrap();
        let bill = article("bill");
        let system = Actor::system();
        let boss = Principal::with_all_permissions(Uuid::now_v7());
        let named = |key: &str| NewFile::new(key, format!("secret-{key}.txt"), "text/plain", "x");

        store(&fx, &about, named("plain")).await.unwrap();
        let kept = store(&fx, &about, named("kept")).await.unwrap();
        fx.blog.keep(&fx.tenant, system, &about, Which::Only(&[kept])).await.unwrap();
        let binned = store(&fx, &about, named("binned")).await.unwrap();
        fx.files.delete(&fx.tenant, &boss, binned).await.unwrap();
        let lent = store(&fx, &about, named("lent")).await.unwrap();
        fx.files.publish(&fx.tenant, &boss, lent).await.unwrap();
        let writer = Principal::new(Uuid::now_v7(), []);
        fx.attachments().attach(&fx.tenant, &writer, &article("2"), lent).await.unwrap();
        // Hoá đơn của bán hàng cũng giữ: ở lại, và vẫn phải giữ.
        let shared = store(&fx, &about, named("shared")).await.unwrap();
        fx.attachments().attach(&fx.tenant, &boss, &bill, shared).await.unwrap();
        fx.blog.keep(&fx.tenant, system, &bill, Which::Only(&[shared])).await.unwrap();
        let hers = store(&fx, &about, named("hers").uploaded_by(fx.ada.user_id())).await.unwrap();

        let before = fx.events(&[]).await.len();
        delete_account(&fx, gone).await.unwrap();
        let mut left: Vec<Uuid> = rows(&fx).await.into_iter().map(|file| file.id).collect();
        left.sort();
        assert_eq!(left, [shared, hers]);
        assert_eq!(fx.files.storage().keys().await.unwrap().len(), 2);
        assert_eq!(listed(&fx, &bill).await, [shared]);
        assert!(fx.files.get(&fx.tenant, &fx.ada, hers).await.is_ok());
        assert!(listed(&fx, &article("2")).await.is_empty());
        for (name, body) in &fx.events(&[]).await[before..] {
            for key in ["plain", "kept", "binned", "lent"] {
                assert!(!body.to_string().contains(&format!("secret-{key}")), "{name}: {body}");
            }
        }
        // Giao lại event: không còn gì để làm.
        delete_account(&fx, gone).await.unwrap();
        assert_eq!(rows(&fx).await.len(), 2);
    })
    .await
    .unwrap();
}

/// Nơi lưu hỏng đúng lúc xoá: lượt xoá báo lỗi, không ai dùng được file nữa; event giao lại thì xoá nốt, không thì lượt dọn mỗi giờ.
#[tokio::test]
async fn xoa_file_ve_nguoi_do_hong_giua_chung_thi_lam_not() {
    for by_sweep in [false, true] {
        TestDatabase::run(async |test| {
            let broken =
                Arc::new(Broken { inner: MemoryStorage::new(), down: AtomicBool::new(false) });
            let limits = crate::testing::no_limits();
            let (files, database) = crate::testing::service_on(test, limits, broken.clone()).await;
            let tenant = TenantContext::default_on(database.clone());
            let blog = owned_by(&files, "blog");
            let ada = crate::takedown::tests::uploader();
            let fx = Fixture { files, database, tenant, ada, blog };
            let gone = Uuid::now_v7();
            let about = RecordKey::new("blog.author", gone).unwrap();
            let id = store(&fx, &about, text("k", "x")).await.unwrap();
            broken.down.store(true, Atomic::SeqCst);
            assert!(delete_account(&fx, gone).await.is_err());
            let boss = Principal::with_all_permissions(Uuid::now_v7());
            assert!(fx.files.get(&fx.tenant, &boss, id).await.is_err());
            broken.down.store(false, Atomic::SeqCst);
            if by_sweep {
                assert_eq!(sweep(&fx).await, 1);
                assert!(fx.events(&["files.file_purged"]).await.is_empty());
            } else {
                delete_account(&fx, gone).await.unwrap();
            }
            assert!(rows(&fx).await.is_empty());
            assert!(broken.inner.keys().await.unwrap().is_empty());
        })
        .await
        .unwrap();
    }
}

/// Bản ghi CUỐI CÙNG giữ file quyết định, không phải bản ghi đã lưu nó: file chung cho hai người mất cùng người xoá tài khoản sau (thứ
/// tự nào cũng vậy); file lưu trên hợp đồng rồi gắn vào hồ sơ một người, hợp đồng đã xoá, thì mất cùng người đó.
#[tokio::test]
async fn file_ve_nguoi_mat_cung_ban_ghi_cuoi_cung_giu_no() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let boss = Principal::with_all_permissions(Uuid::now_v7());
        let named = |key: &str| NewFile::new(key, format!("secret-{key}.txt"), "text/plain", "x");
        let person = || {
            let id = Uuid::now_v7();
            (id, RecordKey::new("blog.author", id).unwrap())
        };
        for stored_on_first in [true, false] {
            let ((first, one), (second, two)) = (person(), person());
            let (from, to) = if stored_on_first { (&one, &two) } else { (&two, &one) };
            let id = store(&fx, from, named("both")).await.unwrap();
            fx.attachments().attach(&fx.tenant, &boss, to, id).await.unwrap();
            let before = fx.events(&[]).await.len();
            delete_account(&fx, first).await.unwrap();
            assert_eq!(listed(&fx, &two).await, [id], "stored on first: {stored_on_first}");
            delete_account(&fx, second).await.unwrap();
            assert!(rows(&fx).await.is_empty(), "stored on first: {stored_on_first}");
            assert_not_named(&fx, before).await;
        }

        let (gone, about) = person();
        let contract = article("contract");
        let id = store(&fx, &contract, named("contract")).await.unwrap();
        fx.attachments().attach(&fx.tenant, &boss, &about, id).await.unwrap();
        fx.blog.withdraw(&fx.tenant, Actor::system(), &contract, Which::All).await.unwrap();
        assert_eq!(listed(&fx, &about).await, [id]);
        let before = fx.events(&[]).await.len();
        delete_account(&fx, gone).await.unwrap();
        assert!(rows(&fx).await.is_empty());
        assert_not_named(&fx, before).await;
        assert!(fx.files.storage().keys().await.unwrap().is_empty());
    })
    .await
    .unwrap();
}

/// Không event nào từ `before` trở đi nêu tên file `secret-…`.
async fn assert_not_named(fx: &Fixture, before: usize) {
    for (name, body) in &fx.events(&[]).await[before..] {
        assert!(!body.to_string().contains("secret-"), "{name}: {body}");
    }
}

/// Lượt xoá tài khoản hỏng giữa chừng (nơi lưu lỗi): trong lúc file chờ xoá nốt, người quản lý xoá hẳn nó, lượt dọn thùng rác xoá nó, hay
/// lần quét virus đang dở trả "nhiễm" — không event nào nêu tên file, và không ai lấy lại được nó.
#[tokio::test]
async fn file_cho_xoa_not_khong_lo_ten() {
    for by_hand in [true, false] {
        TestDatabase::run(async |test| {
            let broken =
                Arc::new(Broken { inner: MemoryStorage::new(), down: AtomicBool::new(false) });
            let limits = crate::testing::no_limits();
            let (mut files, database) =
                crate::testing::service_on(test, limits, broken.clone()).await;
            Arc::get_mut(&mut files).unwrap().scanning = Some(crate::scan::Scanning {
                scanner: Arc::new(Says(ScanVerdict::Infected("Eicar".to_owned()))),
                timeout: std::time::Duration::from_secs(60),
            });
            let tenant = TenantContext::default_on(database.clone());
            let blog = owned_by(&files, "blog");
            let ada = crate::takedown::tests::uploader();
            let fx = Fixture { files, database, tenant, ada, blog };
            let boss = Principal::with_all_permissions(Uuid::now_v7());
            let gone = Uuid::now_v7();
            let about = RecordKey::new("blog.author", gone).unwrap();
            let file = NewFile::new("k", "secret-k.txt", "text/plain", "x");
            let id = store(&fx, &about, file).await.unwrap();
            let scan = fx.row(id).await.scan_id.unwrap();
            let before = fx.events(&[]).await.len();
            broken.down.store(true, Atomic::SeqCst);
            assert!(delete_account(&fx, gone).await.is_err());
            broken.down.store(false, Atomic::SeqCst);

            fx.files.scan_file(&fx.tenant, id, scan).await.unwrap();
            assert_eq!(fx.row(id).await.scan_status, "infected");
            // Người quản lý quét lại mọi file của khách, cả file này.
            let again = RescanFilesJob { status: "infected".to_owned(), after: None };
            fx.files.rescan_batch(&fx.tenant, &again).await.unwrap();
            let scan = fx.row(id).await.scan_id.unwrap();
            fx.files.scan_file(&fx.tenant, id, scan).await.unwrap();
            let restored = fx.files.restore(&fx.tenant, &boss, id).await.unwrap_err();
            assert_eq!(restored.code(), "files.file_unowned");
            if by_hand {
                fx.files.purge(&fx.tenant, &boss, id).await.unwrap();
            } else {
                let later = Timestamp::now() + Duration::from_hours(1);
                Purge::purge(&*fx.files, &fx.tenant, &[id], later).await.unwrap();
            }
            assert!(rows(&fx).await.is_empty());
            assert_not_named(&fx, before).await;
        })
        .await
        .unwrap();
    }
}

/// Module tài khoản giả: chỉ những ID này thuộc về khách.
struct Members(Vec<Uuid>);

#[autoxide_kernel::async_trait]
impl AccountPresence for Members {
    async fn gone(&self, _: &TenantContext, ids: &[Uuid]) -> Result<Vec<Uuid>, Error> {
        Ok(ids.iter().copied().filter(|id| !self.0.contains(id)).collect())
    }

    async fn forget_gone(&self, _: &TenantContext, _: &[Uuid]) -> Result<Vec<Uuid>, Error> {
        Ok(Vec::new())
    }

    async fn still_signed_in(
        &self,
        _: &autoxide_kernel::db::TenantTx,
        _: &TenantContext,
        _: &Principal,
    ) -> Result<(), Error> {
        Ok(())
    }

    async fn belongs(&self, _: &TenantContext, id: Uuid) -> Result<bool, Error> {
        Ok(self.0.contains(&id))
    }
}

/// `uploaded_by` nêu một ID không phải tài khoản của khách: từ chối, không để lại gì, và lượt quét người giữ dữ liệu không nêu ID đó.
#[tokio::test]
async fn nguoi_tai_len_phai_la_tai_khoan() {
    TestDatabase::run(async |test| {
        let mut fx = Fixture::new(test).await;
        let ada = fx.ada.user_id();
        let (mut files, _) = crate::testing::service(test, crate::testing::no_limits()).await;
        let accounts: Arc<dyn AccountPresence> = Arc::new(Members(vec![ada]));
        Arc::get_mut(&mut files).unwrap().accounts = Some(Later::ready(Some(accounts)));
        fx.blog = owned_by(&files, "blog");
        fx.files = files;
        let post = article("1");
        let typed = Uuid::now_v7();
        let refused = store(&fx, &post, text("k", "x").uploaded_by(typed)).await.unwrap_err();
        assert_eq!(
            (refused.code(), refused.kind()),
            ("files.uploader_unknown", ErrorKind::Validation)
        );
        assert!(rows(&fx).await.is_empty());
        assert!(fx.files.storage().keys().await.unwrap().is_empty());
        let owned = store(&fx, &post, text("k", "x").uploaded_by(ada)).await.unwrap();
        assert_eq!(fx.row(owned).await.owner_id, ada);
        store(&fx, &post, text("nobody", "x")).await.unwrap();
        let page = autoxide_kernel::privacy::PeoplePage::new(Uuid::nil(), 100);
        assert_eq!(fx.files.people(&fx.tenant, &page).await.unwrap(), [ada]);
    })
    .await
    .unwrap();
}
