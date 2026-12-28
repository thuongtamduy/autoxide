//! Test của quét virus (cả hai database): máy quét giả sạch / nhiễm / lỗi / chậm / từ chối, job chạy bằng chính
//! handler của nó; tải xuống bị chặn tới khi sạch; khu cách ly; quét lại; ghi đồng thời; cách ly khách.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use autoxide_kernel::database::Database;
use autoxide_kernel::error::ErrorKind;
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::{MemoryStorage, TestDatabase};
use bytes::Bytes;
use futures_util::TryStreamExt as _;
use serde_json::json;

use super::*;
use crate::testing::{no_limits, other_tenant, service, service_on};

#[derive(Clone, Copy)]
enum Mode {
    Clean,
    Infected,
    Fail,
    Slow,
    Refuse,
}

/// Máy quét giả: đọc hết nội dung (như clamd) rồi trả theo `mode`; đếm số lần quét.
struct Fake {
    mode: std::sync::Mutex<Mode>,
    calls: AtomicUsize,
}

impl Fake {
    fn new(mode: Mode) -> Arc<Self> {
        Arc::new(Fake { mode: std::sync::Mutex::new(mode), calls: AtomicUsize::new(0) })
    }

    fn set(&self, mode: Mode) {
        *self.mode.lock().unwrap() = mode;
    }
}

#[autoxide_kernel::async_trait]
impl Scanner for Fake {
    async fn scan(&self, content: ByteStream) -> Result<Verdict, ScanError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let _: Vec<Bytes> = content.try_collect().await.map_err(ScanError::Retry)?;
        let mode = *self.mode.lock().unwrap();
        match mode {
            Mode::Clean => Ok(Verdict::Clean),
            Mode::Infected => Ok(Verdict::Infected("Eicar-Test-Signature".to_owned())),
            Mode::Fail => Err(ScanError::Retry(Error::internal("clamd is down"))),
            Mode::Slow => {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                Ok(Verdict::Clean)
            }
            Mode::Refuse => Err(ScanError::Refused("too large for clamd".to_owned())),
        }
    }

    async fn ping(&self) -> Result<(), Error> {
        Ok(())
    }

    fn describe(&self) -> String {
        "fake scanner".to_owned()
    }
}

fn uploader() -> Principal {
    Principal::new(Uuid::now_v7(), ["files.upload".to_owned()])
}

fn manager() -> Principal {
    Principal::new(Uuid::now_v7(), ["files.manage".to_owned()])
}

fn first_page() -> PageRequest {
    PageRequest::first(10, Default::default())
}

/// Service có máy quét `fake` (hết hạn sau 200 ms) trên nơi lưu trong bộ nhớ.
async fn scanning(test: &TestDatabase, fake: &Arc<Fake>) -> (Arc<FileService>, Database) {
    let (mut files, database) = service_on(test, no_limits(), Arc::new(MemoryStorage::new())).await;
    Arc::get_mut(&mut files).unwrap().scanning =
        Some(Scanning { scanner: fake.clone(), timeout: std::time::Duration::from_millis(200) });
    (files, database)
}

async fn count(database: &Database, sql: &str) -> i64 {
    let rows = autoxide_testkit::all_tenants(database).read().sql(sql).all::<(i64,)>().await;
    rows.unwrap()[0].0
}

async fn scan_jobs(database: &Database) -> i64 {
    count(database, "SELECT COUNT(*) FROM files_jobs WHERE kind = 'files.scan_file'").await
}

async fn infected_events(database: &Database) -> i64 {
    count(database, "SELECT COUNT(*) FROM files_events WHERE name = 'files.file_infected'").await
}

/// Payload của mọi event `files.scan_failed`, theo thứ tự.
async fn failed_events(database: &Database) -> Vec<serde_json::Value> {
    let sql = "SELECT CAST(payload AS TEXT) FROM files_events WHERE name = 'files.scan_failed' ORDER BY id";
    let rows = autoxide_testkit::all_tenants(database).read().sql(sql).all::<(String,)>().await;
    rows.unwrap().iter().map(|(payload,)| serde_json::from_str(payload).unwrap()).collect()
}

/// Job quét lần quét `scan_id` của file `id`.
fn job(tenant: &TenantContext, id: Uuid, scan_id: Uuid, attempt: i32) -> JobContext {
    let payload = json!({"file_id": id, "scan_id": scan_id});
    JobContext::for_tenant(tenant.clone(), SCAN_FILE, payload, attempt)
}

/// Mã lần quét hiện tại của file `id` (đọc thẳng, không qua quyền).
async fn scan_id(tenant: &TenantContext, id: Uuid) -> Uuid {
    let read = tenant.db().read_latest();
    let file = read.find::<FileRow>().with_deleted().filter(FileRow::ID.eq(id)).one().await;
    file.unwrap().unwrap().scan_id.unwrap()
}

/// Chạy job quét lần quét hiện tại của file `id`, bằng handler thật.
async fn run(files: &Arc<FileService>, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
    let scan = scan_id(tenant, id).await;
    ScanFile { service: files.clone() }.run(&job(tenant, id, scan, 1)).await
}

async fn status(files: &FileService, tenant: &TenantContext, id: Uuid) -> FileRecord {
    files.get(tenant, &manager(), id).await.unwrap()
}

async fn download_error(
    files: &FileService,
    tenant: &TenantContext,
    who: &Principal,
    id: Uuid,
) -> Error {
    match files
        .download(tenant, who, id, None, &crate::range::RangeRequest::default(), |_| false)
        .await
    {
        Ok(_) => panic!("the download must be refused"),
        Err(error) => error,
    }
}

/// Không cấu hình máy quét: file `unscanned`, tải xuống được ngay, không đẩy job quét; quét lại báo không có máy quét.
#[tokio::test]
async fn khong_co_may_quet_thi_dung_nhu_cu() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();
        let file = crate::testing::upload(
            &files,
            &tenant,
            &ada,
            "a.txt",
            "application/octet-stream",
            b"hello",
        )
        .await;
        assert_eq!(file.scan_status, "unscanned");
        assert!(
            files
                .download(
                    &tenant,
                    &ada,
                    file.id,
                    None,
                    &crate::range::RangeRequest::default(),
                    |_| false
                )
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(scan_jobs(&database).await, 0);
        let error = files.rescan(&tenant, &manager(), file.id).await.unwrap_err();
        assert_eq!(error.code(), "files.scan_unavailable");
        assert_eq!(error.kind(), ErrorKind::Conflict);
        // Máy chủ không có máy quét nhận phải job quét (cấu hình lệch): trả lỗi để hàng đợi thử lại, không "ăn" job.
        let stray = job(&tenant, file.id, Uuid::now_v7(), 1);
        assert!(ScanFile { service: files.clone() }.run(&stray).await.is_err());
    })
    .await
    .unwrap();
}

/// Sạch: chờ quét thì không ai tải được (kể cả quản lý, kể cả `If-None-Match`); job chạy xong thì tải được; chạy lại
/// không quét thêm.
#[tokio::test]
async fn quet_sach_roi_moi_tai_duoc() {
    TestDatabase::run(async |test| {
        let fake = Fake::new(Mode::Clean);
        let (files, database) = scanning(test, &fake).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();
        let file = crate::testing::upload(
            &files,
            &tenant,
            &ada,
            "a.txt",
            "application/octet-stream",
            b"hello",
        )
        .await;
        assert_eq!(file.scan_status, "pending_scan");
        assert_eq!(scan_jobs(&database).await, 1);
        for who in [&ada, &manager()] {
            let error = download_error(&files, &tenant, who, file.id).await;
            assert_eq!(error.code(), "files.scan_pending");
            assert_eq!(error.kind(), ErrorKind::Conflict);
        }
        let etag = file.etag();
        let error = files
            .download(
                &tenant,
                &ada,
                file.id,
                None,
                &crate::range::RangeRequest::default(),
                |seen| seen == etag,
            )
            .await
            .err();
        assert_eq!(
            error.map(|error| error.code().to_owned()).as_deref(),
            Some("files.scan_pending")
        );

        run(&files, &tenant, file.id).await.unwrap();
        let scanned = status(&files, &tenant, file.id).await;
        assert_eq!((scanned.scan_status.as_str(), scanned.scan_threat), ("clean", None));
        assert!(scanned.scanned_at.is_some());
        assert!(
            files
                .download(
                    &tenant,
                    &ada,
                    file.id,
                    None,
                    &crate::range::RangeRequest::default(),
                    |_| false
                )
                .await
                .unwrap()
                .is_some()
        );
        run(&files, &tenant, file.id).await.unwrap();
        assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
        assert_eq!(infected_events(&database).await, 0);
    })
    .await
    .unwrap();
}

/// Nhiễm: cách ly (không ai tải được), event `files.file_infected`; quản lý thấy trong khu cách ly, chủ file không có
/// quyền xem khu cách ly; khách khác không thấy; xoá thì rời khu cách ly.
#[tokio::test]
async fn file_nhiem_bi_cach_ly() {
    TestDatabase::run(async |test| {
        let fake = Fake::new(Mode::Infected);
        let (files, database) = scanning(test, &fake).await;
        let tenant = TenantContext::default_on(database.clone());
        let other = other_tenant(&database);
        let (ada, boss) = (uploader(), manager());
        let file = crate::testing::upload(
            &files,
            &tenant,
            &ada,
            "bad.exe",
            "application/octet-stream",
            b"EICAR",
        )
        .await;
        let fine = crate::testing::upload(
            &files,
            &tenant,
            &ada,
            "ok.txt",
            "application/octet-stream",
            b"fine",
        )
        .await;
        run(&files, &tenant, file.id).await.unwrap();

        let quarantined = status(&files, &tenant, file.id).await;
        assert_eq!(quarantined.scan_status, "infected");
        assert_eq!(quarantined.scan_threat.as_deref(), Some("Eicar-Test-Signature"));
        assert_eq!(infected_events(&database).await, 1);
        for who in [&ada, &boss] {
            let error = download_error(&files, &tenant, who, file.id).await;
            assert_eq!(error.code(), "files.infected");
        }
        // Chủ file vẫn xem được thông tin (biết vì sao không tải được).
        assert_eq!(files.get(&tenant, &ada, file.id).await.unwrap().scan_status, "infected");

        let page = files.quarantine(&tenant, &boss, &first_page()).await.unwrap();
        assert_eq!(page.data.iter().map(|file| file.id).collect::<Vec<_>>(), vec![file.id]);
        let denied = files.quarantine(&tenant, &ada, &first_page()).await.unwrap_err();
        assert_eq!(denied.code(), "permission_denied");
        assert!(files.quarantine(&other, &boss, &first_page()).await.unwrap().data.is_empty());
        let hidden = files.rescan(&other, &boss, file.id).await.unwrap_err();
        assert_eq!(hidden.code(), "files.file_not_found");
        // Job chạy nhầm khách không đụng file của khách này.
        let fine_scan = scan_id(&tenant, fine.id).await;
        ScanFile { service: files.clone() }.run(&job(&other, fine.id, fine_scan, 1)).await.unwrap();
        assert_eq!(status(&files, &tenant, fine.id).await.scan_status, "pending_scan");

        // Chủ file không tự xoá được file nhiễm; người quản lý xoá được, và file trong thùng rác vẫn ở khu cách ly
        // tới khi xoá vĩnh viễn.
        let kept = files.delete(&tenant, &ada, file.id).await.unwrap_err();
        assert_eq!(kept.code(), "files.quarantined");
        files.delete(&tenant, &boss, file.id).await.unwrap();
        assert_eq!(files.quarantine(&tenant, &boss, &first_page()).await.unwrap().data.len(), 1);
        let kept = files.purge(&tenant, &ada, file.id).await.unwrap_err();
        assert_eq!(kept.code(), "files.quarantined");
        files.purge(&tenant, &boss, file.id).await.unwrap();
        assert!(files.quarantine(&tenant, &boss, &first_page()).await.unwrap().data.is_empty());
    })
    .await
    .unwrap();
}

/// Máy quét lỗi hay chậm: job trả lỗi (hàng đợi thử lại), file vẫn chờ quét; hết lượt thì `scan_failed`; quét lại
/// khi máy quét đã ổn thì sạch. Máy quét từ chối hẳn file thì `scan_failed` ngay, không thử lại.
#[tokio::test]
async fn may_quet_loi_cham_hay_tu_choi() {
    TestDatabase::run(async |test| {
        let fake = Fake::new(Mode::Fail);
        let (files, database) = scanning(test, &fake).await;
        let tenant = TenantContext::default_on(database.clone());
        let (ada, boss) = (uploader(), manager());
        let file = crate::testing::upload(
            &files,
            &tenant,
            &ada,
            "a.txt",
            "application/octet-stream",
            b"hello",
        )
        .await;

        assert!(run(&files, &tenant, file.id).await.is_err());
        assert_eq!(status(&files, &tenant, file.id).await.scan_status, "pending_scan");
        fake.set(Mode::Slow);
        let slow = run(&files, &tenant, file.id).await.unwrap_err();
        assert!(slow.to_string().contains("took longer"), "{slow}");
        // Còn lượt thử thì chưa báo gì.
        assert!(failed_events(&database).await.is_empty());
        assert_eq!(status(&files, &tenant, file.id).await.scan_status, "pending_scan");

        let first = scan_id(&tenant, file.id).await;
        ScanFile { service: files.clone() }
            .gave_up(&job(&tenant, file.id, first, 10), "down")
            .await;
        let failed = status(&files, &tenant, file.id).await;
        assert_eq!(failed.scan_status, "scan_failed");
        assert!(failed.scan_threat.is_some());
        // Chỉ ID: tên file và lý do đọc từ file, theo quyền của người đọc.
        assert_eq!(failed_events(&database).await, [json!({"file_id": file.id})]);
        assert_eq!(
            download_error(&files, &tenant, &ada, file.id).await.code(),
            "files.scan_failed"
        );

        // Chỉ người quản lý quét lại được.
        let denied = files.rescan(&tenant, &ada, file.id).await.unwrap_err();
        assert_eq!(denied.code(), "permission_denied");
        let again = files.rescan(&tenant, &boss, file.id).await.unwrap();
        assert_eq!((again.scan_status.as_str(), again.scan_threat), ("pending_scan", None));
        // Quét lại khi đang chờ quét không tạo lần quét mới.
        let pending = files.rescan(&tenant, &boss, file.id).await.unwrap();
        assert_eq!(pending.scan_id, again.scan_id);
        // `gave_up` muộn của job cũ không ghi đè lần quét mới.
        ScanFile { service: files.clone() }
            .gave_up(&job(&tenant, file.id, first, 10), "late")
            .await;
        assert_eq!(failed_events(&database).await.len(), 1);
        assert_eq!(status(&files, &tenant, file.id).await.scan_status, "pending_scan");
        fake.set(Mode::Clean);
        run(&files, &tenant, file.id).await.unwrap();
        assert_eq!(status(&files, &tenant, file.id).await.scan_status, "clean");

        fake.set(Mode::Refuse);
        let big = crate::testing::upload(
            &files,
            &tenant,
            &ada,
            "big.bin",
            "application/octet-stream",
            b"big",
        )
        .await;
        run(&files, &tenant, big.id).await.unwrap();
        let refused = status(&files, &tenant, big.id).await;
        assert_eq!(refused.scan_status, "scan_failed");
        assert_eq!(refused.scan_threat.as_deref(), Some("too large for clamd"));
        let failed = failed_events(&database).await;
        assert_eq!(failed, [json!({"file_id": file.id}), json!({"file_id": big.id})]);
    })
    .await
    .unwrap();
}

/// Lượt nhiều phần: file ghép xong (job hoàn tất) mới quét, chờ quét tới khi job quét chạy.
#[tokio::test]
async fn luot_nhieu_phan_quet_sau_khi_ghep() {
    TestDatabase::run(async |test| {
        let fake = Fake::new(Mode::Clean);
        let (mut files, database) = scanning(test, &fake).await;
        Arc::get_mut(&mut files).unwrap().uploads.part_bytes = 4;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();
        let content = b"hello world";
        let input = crate::uploads::StartUpload {
            name: "a.txt".into(),
            content_type: "text/plain".into(),
            size: content.len() as u64,
            sha256: None,
        };
        let id = files.start_upload(&tenant, &ada, input).await.unwrap().upload.id;
        crate::testing::send_parts(&files, &tenant, &ada, id, content, None).await;
        assert_eq!(scan_jobs(&database).await, 0, "nothing to scan before the parts are joined");
        let state = files.complete_upload(&tenant, &ada, id).await.unwrap();
        assert_eq!(state.upload.status, "completing");
        let job = JobContext::for_tenant(
            tenant.clone(),
            crate::uploads::COMPLETE_UPLOAD,
            json!({"upload_id": id}),
            1,
        );
        crate::uploads::CompleteUpload { service: files.clone() }.run(&job).await.unwrap();
        assert_eq!(status(&files, &tenant, id).await.scan_status, "pending_scan");
        assert_eq!(scan_jobs(&database).await, 1);
        assert_eq!(download_error(&files, &tenant, &ada, id).await.code(), "files.scan_pending");
        run(&files, &tenant, id).await.unwrap();
        assert!(
            files
                .download(&tenant, &ada, id, None, &crate::range::RangeRequest::default(), |_| {
                    false
                })
                .await
                .unwrap()
                .is_some()
        );
    })
    .await
    .unwrap();
}

/// Ghi đồng thời: hai lượt chạy cùng lúc của job quét một file nhiễm chỉ ghi một event; quét lại chen giữa lúc job
/// đang quét thì kết quả cũ không bị ghi (file vẫn chờ lượt quét mới).
#[tokio::test]
async fn ghi_dong_thoi() {
    TestDatabase::run(async |test| {
        let fake = Fake::new(Mode::Infected);
        let (files, database) = scanning(test, &fake).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();
        let file = crate::testing::upload(
            &files,
            &tenant,
            &ada,
            "bad.exe",
            "application/octet-stream",
            b"EICAR",
        )
        .await;
        let (one, two) = tokio::join!(run(&files, &tenant, file.id), run(&files, &tenant, file.id));
        one.unwrap();
        two.unwrap();
        assert_eq!(infected_events(&database).await, 1);
        assert_eq!(status(&files, &tenant, file.id).await.scan_status, "infected");

        // Quét lại; lượt quét mới (sạch) đang chờ thì một kết quả của lần quét cũ (báo nhiễm) tới muộn: không ghi
        // đè; lần quét mới ghi được.
        let old = scan_id(&tenant, file.id).await;
        let fresh = files.rescan(&tenant, &manager(), file.id).await.unwrap();
        files
            .record_verdict(&tenant, (fresh.id, old), true, Verdict::Infected("Old".into()))
            .await
            .unwrap();
        assert_eq!(status(&files, &tenant, file.id).await.scan_status, "pending_scan");
        fake.set(Mode::Clean);
        run(&files, &tenant, file.id).await.unwrap();
        assert_eq!(status(&files, &tenant, file.id).await.scan_status, "clean");
        assert_eq!(infected_events(&database).await, 1);
    })
    .await
    .unwrap();
}

async fn variant_jobs(database: &Database) -> i64 {
    count(database, "SELECT COUNT(*) FROM files_jobs WHERE kind = 'files.make_variants'").await
}

/// Ảnh chờ quét: chưa dựng ảnh thu nhỏ; quét sạch thì job ảnh thu nhỏ được đẩy cùng lúc ghi kết quả. File bị cách ly
/// (quét lại ra nhiễm): mọi link chia sẻ của nó bị thu hồi, tải bằng link không được, file thôi công khai.
#[tokio::test]
async fn quet_sach_moi_dung_anh_nhiem_thi_thu_hoi_link() {
    TestDatabase::run(async |test| {
        let fake = Fake::new(Mode::Clean);
        let (files, database) = scanning(test, &fake).await;
        let tenant = TenantContext::default_on(database.clone());
        let permissions = ["files.upload", "files.share", "files.share_permanent"];
        let ada = Principal::new(Uuid::now_v7(), permissions.map(str::to_owned));
        let mut image = Vec::new();
        image::ImageBuffer::from_fn(400, 300, |x, _| image::Rgb([x as u8, 1, 2]))
            .write_to(&mut std::io::Cursor::new(&mut image), image::ImageFormat::Png)
            .unwrap();
        let file =
            crate::testing::upload(&files, &tenant, &ada, "a.png", "image/png", &image).await;
        assert_eq!(variant_jobs(&database).await, 0);
        run(&files, &tenant, file.id).await.unwrap();
        assert_eq!(variant_jobs(&database).await, 1);

        let expires_at = Timestamp::now() + Duration::from_hours(1);
        let input = crate::share::NewShareLink {
            expires_at: Some(expires_at),
            permanent: false,
            max_downloads: None,
        };
        let created = files.create_share_link(&tenant, &ada, file.id, input).await.unwrap();
        let raw = created.url.rsplit('/').next().unwrap().to_owned();
        let whole = crate::range::RangeRequest::default();
        let shared = files.shared_link(&tenant, &raw).await.unwrap().unwrap();
        assert!(files.download_shared(&tenant, shared, &whole, |_| false).await.is_ok());
        files.publish(&tenant, &ada, file.id).await.unwrap();
        assert!(files.download_public_id(&tenant, file.id, None, &whole, |_| false).await.is_ok());

        files.rescan(&tenant, &manager(), file.id).await.unwrap();
        fake.set(Mode::Infected);
        run(&files, &tenant, file.id).await.unwrap();
        let read = tenant.db().read_latest();
        let link = read.find::<crate::entity::ShareLinkRow>().one().await.unwrap().unwrap();
        assert!(link.revoked_at.is_some() && link.revoked_by.is_none(), "{link:?}");
        let shared = files.shared_link(&tenant, &raw).await.unwrap().unwrap();
        let error = files.download_shared(&tenant, shared, &whole, |_| false).await.err().unwrap();
        assert_eq!(error.code(), "files.share_link_revoked");
        // Cách ly cũng thôi công khai: địa chỉ công khai 404, dấu công khai bị xoá (quét sạch lại không công khai lại).
        let error = files
            .download_public_id(&tenant, file.id, None, &whole, |_| false)
            .await
            .err()
            .unwrap();
        assert_eq!(error.code(), "files.public_file_not_found");
        assert!(status(&files, &tenant, file.id).await.published_at.is_none());
        // Cũng không tạo link mới được cho file nhiễm.
        let input = crate::share::NewShareLink {
            expires_at: Some(expires_at),
            permanent: false,
            max_downloads: None,
        };
        let refused = files.create_share_link(&tenant, &ada, file.id, input).await.err().unwrap();
        assert_eq!(refused.code(), "files.infected");
    })
    .await
    .unwrap();
}

/// Quét bù: file tải lên khi chưa có máy quét mang `unscanned` (tải được mãi). Bật máy quét rồi quét lại hàng loạt theo
/// trạng thái: job lô đưa mọi file đó về `pending_scan` (một job quét mỗi file), rồi `clean`.
#[tokio::test]
async fn quet_bu_hang_loat_file_chua_quet() {
    TestDatabase::run(async |test| {
        let (mut files, database) =
            service_on(test, no_limits(), Arc::new(MemoryStorage::new())).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();
        let mut ids = Vec::new();
        for index in 0..3 {
            let name = format!("{index}.txt");
            let file =
                crate::testing::upload(&files, &tenant, &ada, &name, "text/plain", b"hello").await;
            assert_eq!(file.scan_status, "unscanned");
            ids.push(file.id);
        }
        let unscanned = || vec!["unscanned".to_owned(), "unscanned".to_owned()];
        let error = files.rescan_files(&tenant, &manager(), unscanned()).await.unwrap_err();
        assert_eq!(error.code(), "files.scan_unavailable");

        let fake = Fake::new(Mode::Clean);
        Arc::get_mut(&mut files).unwrap().scanning = Some(Scanning {
            scanner: fake.clone(),
            timeout: std::time::Duration::from_millis(200),
        });
        let wrong = vec!["clean".to_owned(), "pending_scan".to_owned()];
        let error = files.rescan_files(&tenant, &manager(), wrong).await.unwrap_err();
        assert_eq!(error.fields()[0].field, "scan_status[1]");
        let error = files.rescan_files(&tenant, &ada, unscanned()).await.unwrap_err();
        assert_eq!(error.code(), "permission_denied");
        let taken = files.rescan_files(&tenant, &manager(), unscanned()).await.unwrap();
        assert_eq!(taken, ["unscanned"]);
        let rescans = "SELECT COUNT(*) FROM files_jobs WHERE kind = 'files.rescan_files'";
        assert_eq!(count(&database, rescans).await, 1);

        let payload = json!({"status": "unscanned", "after": null});
        let job = JobContext::for_tenant(tenant.clone(), bulk::RESCAN_FILES, payload, 1);
        bulk::RescanFiles { service: files.clone() }.run(&job).await.unwrap();
        assert_eq!(scan_jobs(&database).await, 3);
        for id in &ids {
            assert_eq!(status(&files, &tenant, *id).await.scan_status, "pending_scan");
            run(&files, &tenant, *id).await.unwrap();
            assert_eq!(status(&files, &tenant, *id).await.scan_status, "clean");
        }
        assert_eq!(fake.calls.load(Ordering::SeqCst), 3);
    })
    .await
    .unwrap();
}
