//! Xuất trace, metrics, log qua OTLP/HTTP tới một collector. Bộ xuất và bộ đọc `traceparent` là
//! toàn tiến trình, nên file này chỉ có MỘT bài test bật bộ xuất.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
// Clippy chỉ tự miễn cho hàm `#[test]`, không miễn cho hàm phụ, nên khai ở đây.
// Trong `src/` thì KHÔNG được khai dòng này (`cargo xtask check` chặn).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use autoxide_host::logging;
use autoxide_host::telemetry::{self, OtlpExport};
use autoxide_kernel::host::config::{LogConfig, LogFilter, LogFormat, LogLevel, TraceConfig};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use opentelemetry::Context;
use opentelemetry::trace::TraceContextExt;

/// `service.instance.id` đưa vào bộ xuất.
const INSTANCE: &str = "0199aaaa-bbbb-7ccc-8ddd-eeeeffff0000";

type Received = Arc<Mutex<Vec<Vec<u8>>>>;

async fn collect(State(received): State<Received>, body: Bytes) {
    received.lock().unwrap().push(body.to_vec());
}

/// Trace context của bên gọi đọc từ header `headers`, bằng bộ đọc toàn tiến trình mà `OtlpExport::start` cài (như lớp
/// HTTP của kernel đọc request đến).
fn remote_context(headers: &[(&str, String)]) -> Context {
    let carrier: HashMap<String, String> =
        headers.iter().map(|(name, value)| ((*name).to_owned(), value.clone())).collect();
    opentelemetry::global::get_text_map_propagator(|propagator| propagator.extract(&carrier))
}

/// Vị trí của `needle` trong `haystack` (dữ liệu nhị phân).
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|window| window == needle)
}

#[test]
fn khong_cau_hinh_collector_thi_khong_xuat_gi() {
    let config = TraceConfig::new(None, "x");
    assert!(OtlpExport::start(&config, INSTANCE).unwrap().is_none());
}

#[test]
fn span_duoc_gui_toi_collector_va_noi_vao_trace_cua_ben_goi() {
    // Bộ xuất trace phải được tạo và tắt NGOÀI runtime tokio, nên bài test này là
    // hàm thường; collector giả chạy trên một runtime riêng ở thread nền.
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let received = Received::default();
    let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let address = listener.local_addr().unwrap();
    let logs = Received::default();
    let metrics = Received::default();
    let collector = Router::new()
        .route("/v1/traces", axum::routing::post(collect))
        .with_state(Arc::clone(&received))
        .merge(
            Router::new()
                .route("/v1/logs", axum::routing::post(collect))
                .with_state(Arc::clone(&logs)),
        )
        .merge(
            Router::new()
                .route("/v1/metrics", axum::routing::post(collect))
                .with_state(Arc::clone(&metrics)),
        );
    runtime.spawn(async move { axum::serve(listener, collector).await.unwrap() });

    // Trước khi bật: không có meter nào để gửi số đo.
    assert!(telemetry::otlp_meter().is_none());
    let config = TraceConfig::new(Some(format!("http://{address}")), "autoxide-test")
        .with_metrics(std::time::Duration::from_secs(60))
        .with_logs();
    let (layers, export) = OtlpExport::start(&config, INSTANCE).unwrap().unwrap();
    // Bật lần hai với metrics là lỗi: meter là toàn tiến trình.
    assert!(OtlpExport::start(&config, INSTANCE).is_err());
    let log = LogConfig::new(LogFilter::level(LogLevel::Info), LogFormat::Text);
    let subscriber = logging::subscriber(&log, std::io::sink, layers);
    // Số đo ghi vào meter đi tới `/v1/metrics` (cầu nối từ macro `metrics` có test riêng trong `src`).
    telemetry::otlp_meter()
        .unwrap()
        .u64_counter("notes_created_total")
        .build()
        .add(2, &[opentelemetry::KeyValue::new("channel", "web")]);

    // Request đến mang `traceparent` của bên gọi (chuẩn W3C Trace Context).
    let trace_id = "4bf92f3577b34da6a3ce929d0e0e4736";
    let remote = remote_context(&[("traceparent", format!("00-{trace_id}-00f067aa0ba902b7-01"))]);
    assert_eq!(remote.span().span_context().trace_id().to_string(), trace_id);
    // Request không mang header đó thì không có trace nào để nối vào.
    assert!(!remote_context(&[]).span().span_context().is_valid());
    let client = autoxide_kernel::unstable::provider::http_client(
        std::time::Duration::from_secs(5),
        autoxide_kernel::unstable::provider::Target::Fixed,
    )
    .unwrap();

    let outgoing = tracing::subscriber::with_default(subscriber, || {
        use tracing_opentelemetry::OpenTelemetrySpanExt;
        let span = tracing::info_span!(
            "checkout",
            "http.route" = "/api/v1/notes",
            "otel.name" = "POST /api/v1/notes",
        );
        span.set_parent(remote).unwrap();
        let _inside = span.enter();
        tracing::info!(order_count = 1, "inside the span");
        // Gọi ra ngoài trong span này: `traceparent` mang cùng trace id, cha là span đang chạy.
        autoxide_kernel::unstable::telemetry::propagate(client.get("http://127.0.0.1/"))
            .build()
            .unwrap()
    });
    let traceparent = outgoing.headers()["traceparent"].to_str().unwrap();
    assert!(traceparent.starts_with(&format!("00-{trace_id}-")), "{traceparent}");
    assert!(!traceparent.contains("00f067aa0ba902b7"), "parent is our span, not the caller's");

    // Tắt = đẩy nốt span còn trong hàng đợi. Sau lời gọi này collector phải nhận đủ.
    export.shutdown().unwrap();

    // Log: mỗi sự kiện `tracing` thành một bản ghi OTLP mang trace id của span đang chạy.
    let log_bodies: Vec<u8> = logs.lock().unwrap().concat();
    assert!(contains(&log_bodies, b"inside the span"), "collector received no log");
    assert!(contains(&log_bodies, b"order_count"));
    // Số đo: tên, nhãn, tên dịch vụ.
    let metric_bodies: Vec<u8> = metrics.lock().unwrap().concat();
    assert!(contains(&metric_bodies, b"notes_created_total"), "collector received no metric");
    assert!(contains(&metric_bodies, b"channel"));
    assert!(contains(&metric_bodies, b"autoxide-test"));

    let bodies = received.lock().unwrap().clone();
    assert!(!bodies.is_empty(), "collector received nothing");
    let all: Vec<u8> = bodies.concat();
    // Thân là protobuf nhị phân; tên span, tên dịch vụ và thuộc tính nằm nguyên
    // dạng chữ bên trong.
    // Tên span theo semantic conventions (`otel.name`) và phiên bản dịch vụ.
    assert!(contains(&all, b"POST /api/v1/notes"));
    assert!(contains(&all, b"service.version"));
    assert!(contains(&all, b"service.instance.id") && contains(&all, INSTANCE.as_bytes()));
    assert!(contains(&metric_bodies, INSTANCE.as_bytes()), "metrics lack service.instance.id");
    assert!(contains(&all, b"autoxide-test"));
    assert!(contains(&all, b"/api/v1/notes"));
    // Span mang trace id của bên gọi (16 byte nhị phân).
    let trace_bytes: Vec<u8> = (0..16)
        .map(|index| u8::from_str_radix(&trace_id[index * 2..index * 2 + 2], 16).unwrap())
        .collect();
    assert!(contains(&all, &trace_bytes), "span is not part of the caller's trace");
    assert!(contains(&log_bodies, &trace_bytes), "log is not linked to the trace");
}
