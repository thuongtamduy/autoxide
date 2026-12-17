//! Test qua REST và MCP của quét virus (cả hai database), với bộ nối clamd THẬT nói chuyện với một clamd giả qua
//! TCP: cấu hình `AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS`, upload, worker thật chạy job quét, tải xuống / khu cách ly /
//! quét lại; bước kiểm `doctor` (PING).

use autoxide_kernel::unstable::storage::ByteStream;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use bytes::Bytes;
use futures_util::StreamExt as _;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

use super::{Clamd, ScanError, Scanner as _, Verdict};

/// Nội dung làm clamd giả báo nhiễm.
const VIRUS: &[u8] = b"X5O!P%@AP-EICAR-TEST";

/// clamd giả: trả lời PING và INSTREAM đúng giao thức (khúc `<độ dài u32 BE><dữ liệu>`, kết thúc bằng khúc 0); nội
/// dung có `EICAR` thì báo nhiễm; tổng quá `max` byte thì báo vượt cỡ và đóng kết nối. Trả `host:port`.
async fn fake_clamd(max: usize) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        loop {
            let Ok((connection, _)) = listener.accept().await else { return };
            tokio::spawn(serve(connection, max));
        }
    });
    address
}

async fn serve(mut connection: TcpStream, max: usize) {
    let mut command = Vec::new();
    let mut byte = [0u8; 1];
    while connection.read_exact(&mut byte).await.is_ok() && byte[0] != 0 {
        command.push(byte[0]);
    }
    let answer: &[u8] = match command.as_slice() {
        b"zPING" => b"PONG\0",
        b"zINSTREAM" => {
            let mut data = Vec::new();
            loop {
                let mut length = [0u8; 4];
                if connection.read_exact(&mut length).await.is_err() {
                    return;
                }
                let length = u32::from_be_bytes(length) as usize;
                if length == 0 {
                    break;
                }
                let mut chunk = vec![0u8; length];
                if connection.read_exact(&mut chunk).await.is_err() {
                    return;
                }
                data.extend_from_slice(&chunk);
                if data.len() > max {
                    let _ = connection.write_all(b"INSTREAM size limit exceeded. ERROR\0").await;
                    return;
                }
            }
            if data.windows(5).any(|window| window == b"EICAR") {
                b"stream: Eicar-Test-Signature FOUND\0"
            } else {
                b"stream: OK\0"
            }
        }
        _ => b"UNKNOWN COMMAND\0",
    };
    let _ = connection.write_all(answer).await;
}

fn stream(chunks: Vec<&'static [u8]>) -> ByteStream {
    futures_util::stream::iter(chunks.into_iter().map(|chunk| Ok(Bytes::from_static(chunk))))
        .boxed()
}

/// Bộ nối nói đúng giao thức: sạch, nhiễm (kể cả khi chữ ký nằm vắt qua hai khúc), vượt cỡ, PING; máy quét không
/// chạy thì lỗi tạm (thử lại).
#[tokio::test]
async fn bo_noi_clamd_noi_dung_giao_thuc() {
    let clamd = Clamd { address: fake_clamd(64).await };
    assert_eq!(clamd.scan(stream(vec![b"hello ", b"world"])).await.unwrap(), Verdict::Clean);
    assert_eq!(
        clamd.scan(stream(vec![b"xx EI", b"CAR yy"])).await.unwrap(),
        Verdict::Infected("Eicar-Test-Signature".to_owned())
    );
    let big: &'static [u8] = Box::leak(vec![b'a'; 200].into_boxed_slice());
    assert!(matches!(clamd.scan(stream(vec![big])).await, Err(ScanError::Refused(_))));
    clamd.ping().await.unwrap();

    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = closed.local_addr().unwrap().to_string();
    drop(closed);
    let down = Clamd { address };
    assert!(matches!(down.scan(stream(vec![b"x"])).await, Err(ScanError::Retry(_))));
    assert!(down.ping().await.is_err());
}

/// `ada`: `files.upload`; `boss`: `files.manage`.
async fn app(test: &TestDatabase, address: &str) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-files-{}", uuid::Uuid::now_v7()));
    TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
        .setting("AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS", address)
        .user("ada", 0xada, &["files.upload"])
        .user("boss", 0xb055, &["files.manage"])
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

async fn drain(app: &TestApp) {
    for _ in 0..20 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
    panic!("the job queue did not empty");
}

async fn upload(app: &TestApp, name: &str, content: &[u8]) -> Value {
    let (status, body) =
        crate::testing::upload_http(app, "ada", name, "application/octet-stream", content).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"]["file"].clone()
}

/// Trọn đường đi qua REST: tải lên → `pending_scan` (tải xuống 409 `files.scan_pending`) → worker quét → sạch thì
/// tải được, nhiễm thì 409 `files.infected` và nằm trong khu cách ly của người quản lý; quét lại trả 202.
#[tokio::test]
async fn quet_virus_qua_rest() {
    TestDatabase::run(async |test| {
        let app = app(test, &fake_clamd(1024 * 1024).await).await;
        let fine = upload(&app, "fine.txt", b"hello").await;
        let bad = upload(&app, "bad.txt", VIRUS).await;
        assert_eq!(fine["scan_status"], "pending_scan");
        let content = |id: &Value| format!("/api/v1/files/{}/content", id.as_str().unwrap());
        let answer = app.get(&content(&fine["id"])).token("ada").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::CONFLICT, "{}", answer.text());
        assert_eq!(answer.json()["code"], "files.scan_pending");

        drain(&app).await;
        let answer = app.get(&content(&fine["id"])).token("ada").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert_eq!(answer.text(), "hello");
        let answer = app.get(&content(&bad["id"])).token("boss").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::CONFLICT);
        assert_eq!(answer.json()["code"], "files.infected");
        let details = app
            .get(&format!("/api/v1/files/{}", bad["id"].as_str().unwrap()))
            .token("ada")
            .send()
            .await
            .unwrap();
        assert_eq!(details.json()["data"]["scan_status"], "infected");
        assert_eq!(details.json()["data"]["scan_threat"], "Eicar-Test-Signature");

        let quarantine = app.get("/api/v1/files/quarantine").token("boss").send().await.unwrap();
        assert_eq!(quarantine.status_code(), StatusCode::OK, "{}", quarantine.text());
        let ids: Vec<Value> =
            quarantine.json()["data"].as_array().unwrap().iter().map(|f| f["id"].clone()).collect();
        assert_eq!(ids, vec![bad["id"].clone()]);
        let denied = app.get("/api/v1/files/quarantine").token("ada").send().await.unwrap();
        assert_eq!(denied.status_code(), StatusCode::FORBIDDEN);

        let path = format!("/api/v1/files/{}/scan", fine["id"].as_str().unwrap());
        let denied = app.post(&path).token("ada").send().await.unwrap();
        assert_eq!(denied.status_code(), StatusCode::FORBIDDEN);
        let again = app.post(&path).token("boss").send().await.unwrap();
        assert_eq!(again.status_code(), StatusCode::ACCEPTED, "{}", again.text());
        assert_eq!(again.json()["data"]["scan_status"], "pending_scan");
        drain(&app).await;
        let answer = app.get(&content(&fine["id"])).token("ada").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);

        // Quét lại hàng loạt theo trạng thái: người thường 403; người quản lý 202, file sạch về `pending_scan`.
        let body = json!({"scan_status": ["clean"]});
        let denied =
            app.post("/api/v1/files/scan").token("ada").json(body.clone()).send().await.unwrap();
        assert_eq!(denied.status_code(), StatusCode::FORBIDDEN);
        let all = app.post("/api/v1/files/scan").token("boss").json(body).send().await.unwrap();
        assert_eq!(all.status_code(), StatusCode::ACCEPTED, "{}", all.text());
        assert_eq!(all.json()["data"]["scan_status"], json!(["clean"]));
        drain(&app).await;
    })
    .await
    .unwrap();
}

/// Tool MCP đi cùng service: khu cách ly, quét lại; `read_file` bị chặn như REST.
#[tokio::test]
async fn quet_virus_qua_mcp() {
    TestDatabase::run(async |test| {
        let app = app(test, &fake_clamd(1024 * 1024).await).await;
        let bad = upload(&app, "bad.txt", VIRUS).await;
        drain(&app).await;
        let boss = app.mcp("boss").await.unwrap();
        let listed = boss
            .call_tool(tool("files.list_quarantined_files", json!({})))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(listed["data"][0]["id"], bad["id"], "{listed}");
        let read = boss.call_tool(tool("files.read_file", json!({"id": bad["id"]}))).await.unwrap();
        assert_eq!(read.is_error, Some(true), "{read:?}");
        let scanned = boss
            .call_tool(tool("files.scan_file", json!({"id": bad["id"]})))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(scanned["data"]["scan_status"], "pending_scan", "{scanned}");
        let all = boss
            .call_tool(tool("files.rescan_files", json!({"scan_status": ["infected"]})))
            .await
            .unwrap();
        assert_ne!(all.is_error, Some(true), "{all:?}");
        assert_eq!(all.structured_content.unwrap()["data"]["scan_status"], json!(["infected"]));
    })
    .await
    .unwrap();
}

/// `ETag` của file đổi cùng kết quả quét: client giữ bản `pending_scan` kèm `If-None-Match` không bị 304 khi quét xong
/// (hay khi quét lại).
#[tokio::test]
async fn etag_doi_khi_ket_qua_quet_doi() {
    TestDatabase::run(async |test| {
        let app = app(test, &fake_clamd(1024 * 1024).await).await;
        let fine = upload(&app, "fine.txt", b"hello").await;
        let uri = format!("/api/v1/files/{}", fine["id"].as_str().unwrap());
        let get = |etag: Option<String>| {
            let mut request = app.get(&uri).token("ada");
            if let Some(etag) = &etag {
                request = request.header("if-none-match", etag);
            }
            async move { request.send().await.unwrap() }
        };

        let pending = get(None).await;
        let pending_etag = pending.header("etag").to_owned();
        assert_eq!(pending.json()["data"]["scan_status"], "pending_scan");
        assert_eq!(get(Some(pending_etag.clone())).await.status_code(), StatusCode::NOT_MODIFIED);

        drain(&app).await;
        let clean = get(Some(pending_etag.clone())).await;
        assert_eq!(clean.status_code(), StatusCode::OK, "{}", clean.text());
        assert_eq!(clean.json()["data"]["scan_status"], "clean");
        let clean_etag = clean.header("etag").to_owned();
        assert_ne!(clean_etag, pending_etag);

        let again = app.post(&format!("{uri}/scan")).token("boss").send().await.unwrap();
        assert_eq!(again.status_code(), StatusCode::ACCEPTED, "{}", again.text());
        let rescanning = get(Some(clean_etag.clone())).await;
        assert_eq!(rescanning.status_code(), StatusCode::OK, "{}", rescanning.text());
        assert_eq!(rescanning.json()["data"]["scan_status"], "pending_scan");
    })
    .await
    .unwrap();
}
