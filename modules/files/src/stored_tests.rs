//! Test của file module tự lưu (cả hai database): thuộc bản ghi ngay từ đầu, gọi lại và gọi chồng nhau chỉ một file, cùng
//! giới hạn / quét / hạn mức như tải lên, cách ly khách, xoá tài khoản, hạn tự xoá, và `Files::public_now`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as Atomic};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Delivered, EventHandler as _};
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::entitlement::UsageCounter as _;
use autoxide_testkit::{MemoryStorage, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use crate::api::{NewFile, RecordKey, ScanError, ScanVerdict, Which};
use crate::entity::{AttachmentRow, FileRow, NO_OWNER, SCAN_PENDING};
use crate::service::StorageCounter;
use crate::takedown::tests::{Fixture, article, owned_by, sorted};

#[path = "stored_faults_tests.rs"]
mod faults;

#[path = "stored_erase_tests.rs"]
mod erase;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0";

fn text(key: &str, content: &str) -> NewFile {
    NewFile::new(key, "report.txt", "text/plain", content.to_owned())
}

async fn store(fx: &Fixture, record: &RecordKey, file: NewFile) -> Result<Uuid, Error> {
    fx.blog.store(&fx.tenant, Actor::system(), record, file).await.map(|info| info.id)
}

async fn listed(fx: &Fixture, tenant: &TenantContext, record: &RecordKey) -> Vec<Uuid> {
    let page = PageRequest::first(50, Order::Asc);
    let page = fx.attachments().list(tenant, record, &page).await.unwrap();
    sorted(&page.data.iter().map(|file| file.id).collect::<Vec<_>>())
}

async fn content(fx: &Fixture, record: &RecordKey, file: Uuid) -> Result<Vec<u8>, String> {
    match fx.attachments().open(&fx.tenant, record, file).await {
        Ok(opened) => Ok(crate::attachments::tests::read(opened).await),
        Err(error) => Err(error.code().to_owned()),
    }
}

/// Khoá nội dung file đang có ở nơi lưu.
async fn contents(fx: &Fixture) -> usize {
    let keys = fx.files.storage().keys_with_prefix("files/").await.unwrap().len();
    keys + fx.files.storage().keys_with_prefix("tenants/").await.unwrap().len()
}

async fn used(fx: &Fixture) -> i64 {
    StorageCounter.count(&fx.tenant).await.unwrap()
}

async fn rows(fx: &Fixture) -> usize {
    let read = fx.tenant.db().read_latest();
    read.find::<FileRow>().with_deleted().all().await.unwrap().len()
}

async fn sweep(fx: &Fixture) -> u64 {
    let tenants = crate::testing::tenants(&fx.database);
    let all = autoxide_testkit::all_tenants(&fx.database);
    fx.files.sweep_expired(&tenants, &all, Timestamp::now()).await.unwrap().done
}

#[tokio::test]
async fn thuoc_ban_ghi_va_goi_lai_chi_mot_file() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let (first, second) = (article("1"), article("2"));
        let id = store(&fx, &first, text("v1", "hello")).await.unwrap();
        let info = fx.blog.store(&fx.tenant, Actor::system(), &first, text("v1", "changed")).await;
        let info = info.unwrap();
        assert_eq!((info.id, info.size, info.content_type.as_str()), (id, 5, "text/plain"));
        assert_eq!(content(&fx, &first, id).await.unwrap(), b"hello");
        // Khoá khác, bản ghi khác: file khác.
        let other_key = store(&fx, &first, text("v2", "hello")).await.unwrap();
        let other_record = store(&fx, &second, text("v1", "hello")).await.unwrap();
        assert_eq!(listed(&fx, &fx.tenant, &first).await, sorted(&[id, other_key]));
        assert_eq!(listed(&fx, &fx.tenant, &second).await, [other_record]);

        // Không của ai: người thường không thấy, `files.manage` thấy; event nói ai làm và không có chủ.
        assert!(fx.files.get(&fx.tenant, &fx.ada, id).await.is_err());
        let boss = Principal::with_all_permissions(Uuid::now_v7());
        assert_eq!(fx.files.get(&fx.tenant, &boss, id).await.unwrap().owner_id, NO_OWNER);
        let recorded = fx.events(&["files.file_uploaded", "files.file_attached"]).await;
        assert_eq!(recorded.len(), 6);
        assert!(recorded[0].1["after"]["owner_id"].is_null(), "{:?}", recorded[0]);
        assert_eq!(recorded[1].1["record"], first.as_str());

        // Tám lần gọi chồng nhau với cùng khoá: một file, một nội dung, một phần hạn mức.
        let (held, kept) = (used(&fx).await, contents(&fx).await);
        let calls = (0..8).map(|_| store(&fx, &second, text("race", "12345")));
        let ids: Vec<Uuid> =
            futures_util::future::join_all(calls).await.into_iter().map(Result::unwrap).collect();
        assert!(ids.iter().all(|one| *one == ids[0]), "{ids:?}");
        assert_eq!((used(&fx).await - held, contents(&fx).await - kept), (5, 1));

        // Bản ghi bị xoá: file không còn ai giữ thì vào thùng rác; khoá được quên cùng liên kết.
        fx.withdraw(&second, Which::All).await;
        assert!(fx.row(other_record).await.deleted_at.is_some());
        let again = store(&fx, &second, text("v1", "hello")).await.unwrap();
        assert_ne!(again, other_record);
    })
    .await
    .unwrap();
}

/// Mọi điều kiện của một lượt tải lên vẫn áp; hỏng thì không để lại dòng, nội dung hay phần hạn mức nào.
#[tokio::test]
async fn cung_gioi_han_nhu_tai_len() {
    TestDatabase::run(async |test| {
        let mut fx = Fixture::new(test).await;
        let post = article("1");
        let fields = |error: Error| {
            let mut found: Vec<String> =
                error.fields().iter().map(|one| one.field.clone()).collect();
            found.sort();
            found
        };
        let big = "x".repeat(1024 * 1024 + 1);
        let wrong = NewFile::new("k", "a/b", "nonsense", big).delete_after(Timestamp::now());
        let error = store(&fx, &post, wrong).await.unwrap_err();
        assert_eq!(fields(error), ["content_type", "delete_after", "name", "size"]);
        let empty = store(&fx, &post, text("k", "")).await.unwrap_err();
        assert_eq!(fields(empty), ["size"]);
        for key in ["", "có dấu", "a b", &"k".repeat(101)] {
            assert_eq!(
                fields(store(&fx, &post, text(key, "x")).await.unwrap_err()),
                ["key"],
                "{key}"
            );
        }
        let disguised = NewFile::new("k", "a.pdf", "application/pdf", PNG);
        assert_eq!(store(&fx, &post, disguised).await.unwrap_err().code(), "files.type_mismatch");
        // Loại thật đọc từ nội dung.
        let guessed = NewFile::new("png", "a.png", "application/octet-stream", PNG);
        let guessed = store(&fx, &post, guessed).await.unwrap();
        assert_eq!(fx.row(guessed).await.content_type, "image/png");
        assert_eq!((rows(&fx).await, contents(&fx).await), (1, 1));

        // Bản ghi của module khác: lỗi lập trình, không đụng gì.
        let bill = RecordKey::new("shop.bill", "1").unwrap();
        assert_eq!(store(&fx, &bill, text("k", "x")).await.unwrap_err().code(), "internal_error");

        // Nơi lưu hỏng: không dòng, không giữ chỗ; gọi lại thì được.
        let broken = Arc::new(Broken { inner: MemoryStorage::new(), down: AtomicBool::new(true) });
        let limits = crate::testing::no_limits();
        let (files, database) = crate::testing::service_on(test, limits, broken.clone()).await;
        fx.blog = owned_by(&files, "blog");
        (fx.files, fx.database) = (files, database);
        assert!(store(&fx, &post, text("late", "x")).await.is_err());
        assert_eq!(rows(&fx).await, 1);
        broken.down.store(false, Atomic::SeqCst);
        let late = store(&fx, &post, text("late", "x")).await.unwrap();
        assert_eq!(content(&fx, &post, late).await.unwrap(), b"x");
    })
    .await
    .unwrap();
}

/// Nơi lưu từ chối ghi và xoá khi `down`.
struct Broken {
    inner: MemoryStorage,
    down: AtomicBool,
}

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::storage::Storage for Broken {
    async fn put(&self, key: &str, content: ByteStream) -> Result<u64, Error> {
        if self.down.load(Atomic::SeqCst) {
            return Err(Error::internal("the storage is away"));
        }
        self.inner.put(key, content).await
    }

    async fn get(
        &self,
        key: &str,
    ) -> Result<Option<autoxide_kernel::unstable::storage::StoredFile>, Error> {
        self.inner.get(key).await
    }

    async fn delete(&self, key: &str) -> Result<(), Error> {
        if self.down.load(Atomic::SeqCst) {
            return Err(Error::internal("the storage is away"));
        }
        self.inner.delete(key).await
    }

    async fn keys(&self) -> Result<Vec<String>, Error> {
        self.inner.keys().await
    }
}

/// Máy quét luôn trả kết quả này.
struct Says(ScanVerdict);

#[autoxide_kernel::async_trait]
impl crate::api::Scanner for Says {
    async fn scan(&self, _: ByteStream) -> Result<ScanVerdict, ScanError> {
        Ok(self.0.clone())
    }

    async fn ping(&self) -> Result<(), Error> {
        Ok(())
    }

    fn describe(&self) -> String {
        "test".to_owned()
    }
}

/// Có máy quét thì file của module cũng chờ kết quả như file tải lên; khách khác không thấy gì của nó.
#[tokio::test]
async fn cho_quet_va_cach_ly_khach() {
    TestDatabase::run(async |test| {
        let limits = crate::testing::no_limits();
        let (mut files, database) = crate::testing::service(test, limits).await;
        Arc::get_mut(&mut files).unwrap().scanning = Some(crate::scan::Scanning {
            scanner: Arc::new(Says(ScanVerdict::Clean)),
            timeout: std::time::Duration::from_secs(5),
        });
        let tenant = TenantContext::default_on(database.clone());
        let blog = owned_by(&files, "blog");
        let fx = Fixture { files, database, tenant, ada: crate::takedown::tests::uploader(), blog };
        let post = article("1");
        let id = store(&fx, &post, text("k", "hello")).await.unwrap();
        assert_eq!(fx.row(id).await.scan_status, SCAN_PENDING);
        assert_eq!(content(&fx, &post, id).await.unwrap_err(), "files.scan_pending");
        let jobs = autoxide_testkit::all_tenants(&fx.database);
        let sql = "SELECT COUNT(*) FROM files_jobs WHERE kind = 'files.scan_file'";
        use autoxide_kernel::unstable::db::SqlQueries as _;
        let queued = jobs.read().sql(sql).all::<(i64,)>().await.unwrap();
        assert_eq!(queued, [(1,)]);

        // Cùng khoá, cùng bản ghi ở khách khác: file riêng của khách đó, nội dung dưới tiền tố của khách đó.
        let other = crate::testing::other_tenant(&fx.database);
        let theirs = fx.blog.store(&other, Actor::system(), &post, text("k", "theirs")).await;
        let theirs = theirs.unwrap().id;
        assert_ne!(theirs, id);
        assert_eq!(listed(&fx, &fx.tenant, &post).await, [id]);
        assert_eq!(listed(&fx, &other, &post).await, [theirs]);
        let prefix = format!("tenants/{}/files/", other.id());
        assert_eq!(fx.files.storage().keys_with_prefix(&prefix).await.unwrap().len(), 1);
    })
    .await
    .unwrap();
}

/// Người tải lên nêu trong `uploaded_by`: file là của họ; xoá tài khoản thì bản ghi giữ file mà không còn ID của họ. File của
/// bản ghi mang chính ID người đó thì không ai giữ: xoá hẳn ngay (`stored_faults_tests.rs`).
#[tokio::test]
async fn nguoi_tai_len_va_xoa_tai_khoan() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let ada = fx.ada.user_id();
        let post = article("1");
        let own = store(&fx, &post, text("own", "x").uploaded_by(ada)).await.unwrap();
        assert_eq!(fx.files.get(&fx.tenant, &fx.ada, own).await.unwrap().owner_id, ada);
        let about = RecordKey::new("blog.author", ada).unwrap();
        let portrait = store(&fx, &about, text("portrait", "x")).await.unwrap();

        let name = autoxide_kernel::privacy::USER_DELETED.to_owned();
        let event = Delivered::new(fx.tenant.clone(), "auth", name, json!({"before": {"id": ada}}));
        fx.files.handle(&event).await.unwrap();
        assert_eq!(fx.row(own).await.owner_id, NO_OWNER);
        assert_eq!(content(&fx, &post, own).await.unwrap(), b"x");
        assert_eq!(rows(&fx).await, 1, "{portrait} không chờ trong thùng rác");
        assert!(listed(&fx, &fx.tenant, &about).await.is_empty());
    })
    .await
    .unwrap();
}

/// Tới hạn: xoá hẳn cả dòng, liên kết và nội dung, dù còn sống hay đã vào thùng rác; bản ghi phải giữ thì chờ tới khi thôi
/// giữ. File không hạn và chưa tới hạn không bị đụng.
#[tokio::test]
async fn tu_xoa_khi_toi_han() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let post = article("1");
        let soon = Timestamp::now() + Duration::from_hours(1);
        let dated = |key: &str| text(key, "x").delete_after(soon);
        let live = store(&fx, &post, dated("live")).await.unwrap();
        let binned =
            store(&fx, &post, dated("binned").uploaded_by(fx.ada.user_id())).await.unwrap();
        let kept = store(&fx, &post, dated("kept")).await.unwrap();
        let later = text("later", "x").delete_after(soon + Duration::from_hours(9));
        let later = store(&fx, &post, later).await.unwrap();
        let forever = store(&fx, &post, text("forever", "x")).await.unwrap();
        fx.files.delete(&fx.tenant, &fx.ada, binned).await.unwrap();
        let system = Actor::system();
        fx.blog.keep(&fx.tenant, system, &post, Which::Only(&[kept])).await.unwrap();

        assert_eq!(sweep(&fx).await, 0);
        test.clock().advance(Duration::from_mins(61));
        assert_eq!(sweep(&fx).await, 2);
        assert_eq!(listed(&fx, &fx.tenant, &post).await, sorted(&[kept, later, forever]));
        assert_eq!((rows(&fx).await, contents(&fx).await, used(&fx).await), (3, 3, 3));
        let read = fx.tenant.db().read_latest();
        assert_eq!(read.find::<AttachmentRow>().all().await.unwrap().len(), 3);
        assert_eq!(fx.events(&["files.file_purged"]).await.len(), 2);
        assert_eq!(content(&fx, &post, live).await.unwrap_err(), "files.file_not_found");

        fx.blog.unkeep(&fx.tenant, system, &post, Which::Only(&[kept])).await.unwrap();
        assert_eq!((sweep(&fx).await, sweep(&fx).await), (1, 0));
        test.clock().advance(Duration::from_hours(24 * 3650));
        assert_eq!(sweep(&fx).await, 1);
        assert_eq!(listed(&fx, &fx.tenant, &post).await, [forever]);
    })
    .await
    .unwrap();
}

/// `public_now` trả lời theo bản vừa commit dù bản sao đọc đang trễ, cùng luật với địa chỉ công khai; `public_files` thì
/// được trễ.
#[tokio::test]
async fn dang_cong_khai_theo_ban_vua_commit() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let post = article("1");
        let open = fx.public("open", &[&post]).await;
        let private = fx.upload("private", &[&post]).await;
        let binned = fx.public("binned", &[]).await;
        fx.files.delete(&fx.tenant, &fx.ada, binned).await.unwrap();
        let ask = async |ids: &[Uuid]| {
            let now = fx.files.public_now(&fx.tenant, ids).await.unwrap();
            sorted(&now.into_iter().collect::<Vec<_>>())
        };
        let all = [open, open, private, binned, Uuid::now_v7()];
        assert_eq!(ask(&all).await, [open]);
        assert!(ask(&[]).await.is_empty());
        let other = crate::testing::other_tenant(&fx.database);
        assert!(fx.files.public_now(&other, &all).await.unwrap().is_empty());
        let many: Vec<Uuid> = (0..201).map(|_| Uuid::now_v7()).collect();
        let error = fx.files.public_now(&fx.tenant, &many).await.unwrap_err();
        assert_eq!(error.fields()[0].code, "too_many");

        test.freeze_reads(&fx.database).await.unwrap();
        fx.files.publish(&fx.tenant, &fx.ada, private).await.unwrap();
        fx.hide(&post, Which::Only(&[open])).await;
        assert_eq!(ask(&all).await, [private]);
        assert!(fx.files.public_files(&fx.tenant, &all).await.unwrap().contains_key(&open));
    })
    .await
    .unwrap();
}
