//! Test xoá hẳn file về một người khi tài khoản của họ bị xoá (cả hai database): file nào mất, file nào ở lại, hỏng giữa chừng, và
//! không event nào nêu tên file.

use std::sync::atomic::{AtomicBool, Ordering as Atomic};
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::trash::Purge;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Delivered, EventHandler as _};
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::storage::{Storage, StoredFile};
use autoxide_testkit::{MemoryStorage, TestDatabase};
use uuid::Uuid;

use super::faults::{listed, rows};
use super::{Broken, store, sweep, text};
use crate::api::{NewFile, RecordKey, ScanError, ScanVerdict, Which};
use crate::scan::bulk::RescanFilesJob;
use crate::takedown::tests::{Fixture, article, owned_by};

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
/// lần quét virus đang dở trả "nhiễm" — không event nào nêu tên file, và không ai lấy lại được nó. File không chủ về người đó, và file chính
/// họ tải lên (`own`).
#[tokio::test]
async fn file_cho_xoa_not_khong_lo_ten() {
    for (by_hand, own) in [(true, false), (false, false), (true, true), (false, true)] {
        TestDatabase::run(async |test| {
            let scanner = Arc::new(Waits::default());
            let broken =
                Arc::new(Broken { inner: MemoryStorage::new(), down: AtomicBool::new(false) });
            let limits = crate::testing::no_limits();
            let (mut files, database) =
                crate::testing::service_on(test, limits, broken.clone()).await;
            Arc::get_mut(&mut files).unwrap().scanning = Some(crate::scan::Scanning {
                scanner: scanner.clone(),
                timeout: std::time::Duration::from_secs(60),
            });
            let tenant = TenantContext::default_on(database.clone());
            let blog = owned_by(&files, "blog");
            let ada = crate::takedown::tests::uploader();
            let fx = Fixture { files, database, tenant, ada, blog };
            let boss = Principal::with_all_permissions(Uuid::now_v7());
            let gone = Uuid::now_v7();
            let about = RecordKey::new("blog.author", gone).unwrap();
            let mut file = NewFile::new("k", "secret-k.txt", "text/plain", "x");
            if own {
                file = file.uploaded_by(gone);
            }
            let id = store(&fx, &about, file).await.unwrap();
            let scan = fx.row(id).await.scan_id.unwrap();
            let scanning = tokio::spawn({
                let (files, tenant) = (fx.files.clone(), fx.tenant.clone());
                async move { files.scan_file(&tenant, id, scan).await }
            });
            scanner.started.notified().await;
            let before = fx.events(&[]).await.len();
            broken.down.store(true, Atomic::SeqCst);
            assert!(delete_account(&fx, gone).await.is_err());
            broken.down.store(false, Atomic::SeqCst);

            // Máy quét nhận file trước khi tài khoản bị xoá, trả lời sau đó.
            scanner.go.notify_one();
            scanning.await.unwrap().unwrap();
            assert_eq!(fx.row(id).await.scan_status, "infected");
            // Người quản lý quét lại mọi file của khách, cả file này: không có gì để quét nữa.
            let again =
                RescanFilesJob { status: "infected".to_owned(), after: None, evidence: false };
            fx.files.rescan_batch(&fx.tenant, &again).await.unwrap();
            let scan = fx.row(id).await.scan_id.unwrap();
            fx.files.scan_file(&fx.tenant, id, scan).await.unwrap();
            assert_eq!(fx.row(id).await.scan_status, "pending_scan");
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

/// Máy quét thấy virus, nhưng chỉ trả lời khi được thả.
#[derive(Default)]
struct Waits {
    started: tokio::sync::Notify,
    go: tokio::sync::Notify,
}

#[autoxide_kernel::async_trait]
impl crate::api::Scanner for Waits {
    async fn scan(&self, _: ByteStream) -> Result<ScanVerdict, ScanError> {
        self.started.notify_one();
        self.go.notified().await;
        Ok(ScanVerdict::Infected("Eicar".to_owned()))
    }

    async fn ping(&self) -> Result<(), Error> {
        Ok(())
    }

    fn describe(&self) -> String {
        "test".to_owned()
    }
}

/// Nơi lưu không xoá được nội dung của một file: file đó còn lại chờ lượt sau, nhưng không giữ file về người khác lại.
#[tokio::test]
async fn mot_file_khong_xoa_duoc_khong_chan_file_khac() {
    TestDatabase::run(async |test| {
        let storage = Arc::new(Stuck { inner: MemoryStorage::new(), key: Mutex::new(None) });
        let limits = crate::testing::no_limits();
        let (files, database) = crate::testing::service_on(test, limits, storage.clone()).await;
        let tenant = TenantContext::default_on(database.clone());
        let blog = owned_by(&files, "blog");
        let ada = crate::takedown::tests::uploader();
        let fx = Fixture { files, database, tenant, ada, blog };
        let mut people = Vec::new();
        for _ in 0..2 {
            let person = Uuid::now_v7();
            let about = RecordKey::new("blog.author", person).unwrap();
            people.push((person, store(&fx, &about, text("k", "x")).await.unwrap()));
        }
        let [(first, stuck), (second, _)] = people[..] else { panic!("two people") };
        *storage.key.lock().unwrap() = Some(stuck.to_string());
        assert!(delete_account(&fx, first).await.is_err());
        // Event của người thứ hai cũng báo lỗi (file kẹt là việc còn dở của khách), nhưng file về họ đã mất.
        assert!(delete_account(&fx, second).await.is_err());
        let left: Vec<Uuid> = rows(&fx).await.into_iter().map(|file| file.id).collect();
        assert_eq!(left, [stuck]);
        *storage.key.lock().unwrap() = None;
        delete_account(&fx, first).await.unwrap();
        assert!(rows(&fx).await.is_empty());
        assert!(storage.inner.keys().await.unwrap().is_empty());
    })
    .await
    .unwrap();
}

/// Nơi lưu không xoá được nội dung có khoá chứa `key`.
struct Stuck {
    inner: MemoryStorage,
    key: Mutex<Option<String>>,
}

#[autoxide_kernel::async_trait]
impl Storage for Stuck {
    async fn put(&self, key: &str, content: ByteStream) -> Result<u64, Error> {
        self.inner.put(key, content).await
    }

    async fn get(&self, key: &str) -> Result<Option<StoredFile>, Error> {
        self.inner.get(key).await
    }

    async fn delete(&self, key: &str) -> Result<(), Error> {
        if self.key.lock().unwrap().as_ref().is_some_and(|stuck| key.contains(stuck)) {
            return Err(Error::internal("the storage is down"));
        }
        self.inner.delete(key).await
    }

    async fn keys(&self) -> Result<Vec<String>, Error> {
        self.inner.keys().await
    }
}
