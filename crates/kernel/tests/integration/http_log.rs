//! Log của lớp HTTP: mỗi request một dòng log JSON kèm request id, lỗi 5xx kèm nguyên nhân gốc, không ghi đường dẫn
//! thô hay query string. Tách khỏi `http.rs` theo trách nhiệm.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use axum::body::Body;
use axum::http::Request;
use tracing::level_filters::LevelFilter;

use super::http::{app, get, send};

/// Nơi ghi log vào bộ nhớ, để test đọc lại.
#[derive(Clone, Default)]
struct LogBuffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuffer {
    type Writer = LogBuffer;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Bộ ghi log JSON giống dạng `AUTOXIDE_LOG_FORMAT=json` của binary (`autoxide_host::logging`): trường của sự kiện
/// ở cấp cao nhất, kèm trường của span hiện tại. Kernel không phụ thuộc `autoxide-host`, nên test tự dựng.
pub(crate) fn json_subscriber<W>(
    level: LevelFilter,
    writer: W,
) -> impl tracing::Subscriber + Send + Sync
where
    W: for<'a> tracing_subscriber::fmt::MakeWriter<'a> + Send + Sync + 'static,
{
    tracing_subscriber::fmt()
        .json()
        .flatten_event(true)
        .with_current_span(true)
        .with_span_list(false)
        .with_ansi(false)
        .with_max_level(level)
        .with_writer(writer)
        .finish()
}

/// Gửi `request` với log JSON ở mức `level` được bắt lại; trả về các dòng log.
async fn logged(level: LevelFilter, request: Request<Body>) -> Vec<serde_json::Value> {
    let buffer = LogBuffer::default();
    let subscriber = json_subscriber(level, buffer.clone());
    // Bộ nhận log này chỉ có hiệu lực trên thread hiện tại, tới khi `_guard` bị drop (vì sao qua testkit: xem
    // `thread_subscriber`).
    let _guard = autoxide_testkit::thread_subscriber(subscriber);
    send(app(), request).await;
    let text = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
    text.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

#[tokio::test]
async fn moi_request_mot_dong_log_kem_request_id() {
    let request = Request::builder()
        .uri("/api/v1/notes/987654321?token=s3cr3t")
        .header("x-request-id", "trace-1")
        .body(Body::empty())
        .unwrap();

    let lines = logged(LevelFilter::INFO, request).await;

    assert_eq!(lines.len(), 1, "{lines:?}");
    let line = &lines[0];
    assert_eq!(line["message"], "request completed");
    assert_eq!(line["level"], "INFO");
    assert_eq!(line["status"], 404);
    assert_eq!(line["route"], "/api/v1/notes/{id}");
    assert_eq!(line["span"]["request_id"], "trace-1");
    assert_eq!(line["span"]["method"], "GET");
    // Span ghi mẫu route, không ghi đường dẫn thô: đoạn đường dẫn có thể là token (link tải file
    // số, trạng thái thanh toán, webhook của đối tác).
    assert_eq!(line["span"]["http.route"], "/api/v1/notes/{id}");
    assert!(line["span"].get("path").is_none(), "{line}");
    assert!(line["elapsed_ms"].is_u64(), "{line}");
    // Đường dẫn thô và query string không bao giờ vào log.
    assert!(!line.to_string().contains("s3cr3t"), "{line}");
    assert!(!line.to_string().contains("987654321"), "{line}");
}

#[tokio::test]
async fn loi_5xx_duoc_ghi_kem_nguyen_nhan_goc() {
    let lines = logged(LevelFilter::INFO, get("/api/v1/notes/panic")).await;

    let line = lines.last().unwrap();
    assert_eq!(line["level"], "ERROR");
    assert_eq!(line["message"], "request failed");
    assert_eq!(line["status"], 500);
    // Thứ client không được thấy thì người vận hành thấy trong log.
    assert!(line["error"].as_str().unwrap().contains("secret internal detail"), "{line}");
}

#[tokio::test]
async fn request_khong_khop_route_va_health_check_duoc_ghi_dung_muc() {
    let lines = logged(LevelFilter::INFO, get("/nowhere/s3cr3t")).await;
    assert_eq!(lines[0]["route"], "unmatched");
    assert!(!lines[0].to_string().contains("s3cr3t"), "{}", lines[0]);
    assert_eq!(lines[0]["status"], 404);

    // Health check ghi ở mức debug: ở mức info thì không có dòng nào.
    assert!(logged(LevelFilter::INFO, get("/health/live")).await.is_empty());
    let lines = logged(LevelFilter::DEBUG, get("/health/live")).await;
    assert!(lines.iter().any(|line| line["level"] == "DEBUG"), "{lines:?}");
}
