//! Máy quét do module khác cắm vào (`api::Scanner`, dùng nếu có), cả hai database: module quét giả đăng ký SAU
//! `files` vẫn được dùng (kernel start nó trước); sạch tải được, nhiễm bị cách ly và ghi event `files.file_infected`
//! (module `notifications` báo người quản lý từ event này), lỗi tạm giữ `pending_scan`, từ chối thành `scan_failed`;
//! không có module quét thì như cũ; có cả module quét và clamd là lỗi khởi động.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::storage::ByteStream;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use futures_util::TryStreamExt as _;
use serde_json::Value;

use crate::api::{ScanError, ScanVerdict, Scanner};

/// Máy quét giả: đọc hết nội dung; có `VIRUS` thì nhiễm, có `BROKEN` thì lỗi tạm, có `HUGE` thì từ chối.
struct Fake {
    calls: AtomicUsize,
}

#[autoxide_kernel::async_trait]
impl Scanner for Fake {
    async fn scan(&self, content: ByteStream) -> Result<ScanVerdict, ScanError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        // Đọc theo luồng như máy quét thật: chỉ giữ đoạn đang xét cùng đuôi ngắn của đoạn trước (dấu hiệu nằm vắt
        // qua hai đoạn vẫn thấy), không gom cả file vào RAM.
        let mut content = content;
        let mut text = String::new();
        let mut seen = String::new();
        while let Some(chunk) = content.try_next().await.map_err(ScanError::Retry)? {
            let window = format!("{}{}", tail(&text), String::from_utf8_lossy(&chunk));
            for marker in ["VIRUS", "BROKEN", "HUGE"] {
                if window.contains(marker) && !seen.contains(marker) {
                    seen.push_str(marker);
                }
            }
            text = window;
        }
        let text = seen;
        if text.contains("VIRUS") {
            Ok(ScanVerdict::Infected("Test-Signature".to_owned()))
        } else if text.contains("BROKEN") {
            Err(ScanError::Retry(Error::internal("the scanner is down")))
        } else if text.contains("HUGE") {
            Err(ScanError::Refused("larger than the scanner accepts".to_owned()))
        } else {
            Ok(ScanVerdict::Clean)
        }
    }

    async fn ping(&self) -> Result<(), Error> {
        Ok(())
    }

    fn describe(&self) -> String {
        "fake scanner".to_owned()
    }
}

/// Vài ký tự cuối của `text` (đủ dài cho dấu hiệu dài nhất).
fn tail(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    chars[chars.len().saturating_sub(8)..].iter().collect()
}

/// Module ở "repo khác" cắm máy quét giả.
struct ScannerModule(Arc<Fake>);

impl Module for ScannerModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("fake_scanner", "A fake virus scanner.").provides::<dyn Scanner>()
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.provide::<dyn Scanner>(self.0.clone())
    }
}

fn fake() -> Arc<Fake> {
    Arc::new(Fake { calls: AtomicUsize::new(0) })
}

/// `ada`: `files.upload`; `boss`: `files.manage`. `scanner`: module quét, đăng ký SAU `files`.
async fn app(
    test: &TestDatabase,
    scanner: Option<&Arc<Fake>>,
    clamd: Option<&str>,
) -> Result<TestApp, String> {
    let dir = std::env::temp_dir().join(format!("autoxide-files-{}", uuid::Uuid::now_v7()));
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
        .user("ada", 0xada, &["files.upload"])
        .user("boss", 0xb055, &["files.manage"])
        .module(crate::module());
    if let Some(address) = clamd {
        builder = builder.setting("AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS", address);
    }
    if let Some(scanner) = scanner {
        builder = builder.module(ScannerModule(scanner.clone()));
    }
    builder.build().await.map_err(|error| error.to_string())
}

async fn upload(app: &TestApp, name: &str, content: &[u8]) -> Value {
    let (status, body) =
        crate::testing::upload_http(app, "ada", name, "application/octet-stream", content).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"]["file"].clone()
}

async fn drain(app: &TestApp) {
    for _ in 0..20 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
    panic!("the job queue did not empty");
}

async fn details(app: &TestApp, file: &Value) -> Value {
    let path = format!("/api/v1/files/{}", file["id"].as_str().unwrap());
    app.get(&path).token("boss").send().await.unwrap().json()["data"].clone()
}

async fn download(app: &TestApp, file: &Value) -> (StatusCode, Value) {
    let path = format!("/api/v1/files/{}/content", file["id"].as_str().unwrap());
    let answer = app.get(&path).token("boss").send().await.unwrap();
    let body = if answer.status_code() == StatusCode::OK { Value::Null } else { answer.json() };
    (answer.status_code(), body)
}

#[tokio::test]
async fn may_quet_cam_ngoai_sach_va_nhiem() {
    TestDatabase::run(async |test| {
        let scanner = fake();
        let app = app(test, Some(&scanner), None).await.unwrap();
        let fine = upload(&app, "fine.txt", b"hello").await;
        let bad = upload(&app, "bad.txt", b"a VIRUS inside").await;
        assert_eq!(fine["scan_status"], "pending_scan");
        assert_eq!(download(&app, &fine).await.1["code"], "files.scan_pending");

        drain(&app).await;
        assert_eq!(scanner.calls.load(Ordering::SeqCst), 2);
        assert_eq!(details(&app, &fine).await["scan_status"], "clean");
        assert_eq!(download(&app, &fine).await.0, StatusCode::OK);
        let infected = details(&app, &bad).await;
        assert_eq!(infected["scan_status"], "infected");
        assert_eq!(infected["scan_threat"], "Test-Signature");
        let (status, body) = download(&app, &bad).await;
        assert_eq!((status, body["code"].clone()), (StatusCode::CONFLICT, "files.infected".into()));
        let quarantine = app.get("/api/v1/files/quarantine").token("boss").send().await.unwrap();
        assert_eq!(quarantine.json()["data"][0]["id"], bad["id"]);
        // Event cho người quản lý (module `notifications` nghe nó).
        let events = autoxide_testkit::all_tenants(app.database())
            .read()
            .sql("SELECT COUNT(*) FROM files_events WHERE name = 'files.file_infected'")
            .all::<(i64,)>()
            .await
            .unwrap();
        assert_eq!(events[0].0, 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn may_quet_cam_ngoai_loi_tam_va_tu_choi() {
    TestDatabase::run(async |test| {
        let scanner = fake();
        let app = app(test, Some(&scanner), None).await.unwrap();
        let broken = upload(&app, "broken.txt", b"BROKEN").await;
        let huge = upload(&app, "huge.txt", b"HUGE").await;
        drain(&app).await;
        // Lỗi tạm: chờ thử lại theo backoff, vẫn chặn tải xuống.
        assert_eq!(details(&app, &broken).await["scan_status"], "pending_scan");
        assert_eq!(download(&app, &broken).await.1["code"], "files.scan_pending");
        // Từ chối hẳn: `scan_failed` ngay, người quản lý quét lại được.
        let refused = details(&app, &huge).await;
        assert_eq!(refused["scan_status"], "scan_failed");
        assert_eq!(refused["scan_threat"], "larger than the scanner accepts");
        assert_eq!(download(&app, &huge).await.1["code"], "files.scan_failed");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khong_co_may_quet_thi_nhu_cu() {
    TestDatabase::run(async |test| {
        let app = app(test, None, None).await.unwrap();
        let file = upload(&app, "fine.txt", b"hello").await;
        assert_eq!(file["scan_status"], "unscanned");
        assert_eq!(download(&app, &file).await.0, StatusCode::OK);
        let path = format!("/api/v1/files/{}/scan", file["id"].as_str().unwrap());
        let again = app.post(&path).token("boss").send().await.unwrap();
        assert_eq!(again.status_code(), StatusCode::CONFLICT);
        assert_eq!(again.json()["code"], "files.scan_unavailable");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn co_ca_module_quet_va_clamd_la_loi_khoi_dong() {
    TestDatabase::run(async |test| {
        let error = app(test, Some(&fake()), Some("127.0.0.1:3310")).await.err().unwrap();
        assert!(error.contains("AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS is set too"), "{error}");
        assert!(error.contains("fake scanner"), "{error}");
    })
    .await
    .unwrap();
}
