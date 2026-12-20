//! Exports traces (distributed tracing), and optionally metrics and logs, to an OpenTelemetry collector
//! through OTLP/HTTP.
//!
//! Each `tracing` span (e.g. the `request` span of the HTTP layer) becomes an OpenTelemetry span. When a
//! request carries the `traceparent` header (the W3C Trace Context standard), its span links to the caller's
//! trace; with `AUTOXIDE_OTEL_TRUST_TRACEPARENT` it joins that trace, so one operation that passes through many
//! services can be seen as one trace.
//!
//! With `AUTOXIDE_OTEL_METRICS`, the measurements recorded with the `metrics` macros are also exported (see
//! [`otlp_meter`] and [`Metrics::install`](crate::metrics::Metrics::install)); with `AUTOXIDE_OTEL_LOGS`, every
//! log event is also sent as an OTLP log record carrying the current trace and span id.
//!
//! Fully off when `OTEL_EXPORTER_OTLP_ENDPOINT` is not configured. Reading the incoming `traceparent` is the
//! kernel's HTTP layer's job (`autoxide_kernel::telemetry::remote_context`); this file only sends data out.

use std::fmt;
use std::sync::OnceLock;

use opentelemetry::KeyValue;
use opentelemetry::metrics::{Meter, MeterProvider};
use opentelemetry::trace::TracerProvider;
use opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge;
use opentelemetry_otlp::{
    LogExporter, MetricExporter, OTEL_EXPORTER_OTLP_TIMEOUT_DEFAULT, SpanExporter,
    WithExportConfig, WithHttpConfig,
};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::logs::SdkLoggerProvider;
use opentelemetry_sdk::metrics::{PeriodicReader, SdkMeterProvider};
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::resource::TelemetryResourceDetector;
use opentelemetry_sdk::trace::{Sampler, SdkTracerProvider};
use tracing_subscriber::Layer;
use tracing_subscriber::filter::filter_fn;

use autoxide_kernel::host::config::{TraceConfig, TraceSampler};

use crate::logging::BoxedLayer;

/// `OTEL_EXPORTER_OTLP_HEADERS` as the map the exporters take.
fn header_map(config: &TraceConfig) -> std::collections::HashMap<String, String> {
    config.headers.iter().cloned().collect()
}

fn sampler(choice: &TraceSampler) -> Sampler {
    match choice {
        TraceSampler::AlwaysOn => Sampler::AlwaysOn,
        TraceSampler::AlwaysOff => Sampler::AlwaysOff,
        TraceSampler::Ratio(ratio) => Sampler::TraceIdRatioBased(*ratio),
        TraceSampler::ParentBased(inner) => Sampler::ParentBased(Box::new(sampler(inner))),
        // `TraceSampler` là `non_exhaustive`: một kiểu lấy mẫu mới mà host chưa biết thì ghi hết, như mặc định.
        _ => Sampler::ParentBased(Box::new(Sampler::AlwaysOn)),
    }
}

/// Name of the instrumentation scope of everything Autoxide exports.
const SCOPE: &str = "autoxide";

/// The meter provider of the running export, when metrics are exported. Process-wide (like the `metrics`
/// recorder it feeds): [`Metrics::install`](crate::metrics::Metrics::install) runs later, in the tokio runtime,
/// and reaches it through [`otlp_meter`].
static METER_PROVIDER: OnceLock<SdkMeterProvider> = OnceLock::new();

/// The meter to pass to [`Metrics::install`](crate::metrics::Metrics::install), when the running export
/// sends metrics (`AUTOXIDE_OTEL_METRICS`); `None` otherwise.
pub fn otlp_meter() -> Option<Meter> {
    METER_PROVIDER.get().map(|provider| provider.meter(SCOPE))
}

/// Error when turning on OpenTelemetry export.
#[derive(Debug)]
pub struct TelemetryError(String);

impl fmt::Display for TelemetryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "telemetry: {}", self.0)
    }
}

impl std::error::Error for TelemetryError {}

/// The running OpenTelemetry export. Call [`shutdown`](Self::shutdown) before the process exits to flush the
/// spans, metrics and logs still in the queue.
pub struct OtlpExport {
    traces: SdkTracerProvider,
    metrics: Option<SdkMeterProvider>,
    logs: Option<SdkLoggerProvider>,
}

impl OtlpExport {
    /// Turns on export according to `config`. Returns `None` when no collector is configured; otherwise
    /// returns the layers to pass to [`logging::init`](crate::logging::init) together with the handle used to
    /// shut it down. With metrics on, [`otlp_meter`] then returns the meter; a second start with metrics on
    /// is an error.
    ///
    /// `instance_id` becomes `service.instance.id` of the traces, metrics and logs: unique per process (a UUIDv7
    /// made at start), so several pods or restarts of one service never write over each other's series.
    ///
    /// **Must be called OUTSIDE the tokio runtime** (before `block_on`), and so must [`shutdown`]: the senders
    /// use a synchronous-style HTTP client on threads of their own, which must not be created or dropped
    /// inside async code.
    ///
    /// [`shutdown`]: Self::shutdown
    pub fn start(
        config: &TraceConfig,
        instance_id: &str,
    ) -> Result<Option<(Vec<BoxedLayer>, OtlpExport)>, TelemetryError> {
        let Some(endpoint) = &config.otlp_endpoint else {
            return Ok(None);
        };
        autoxide_kernel::unstable::tls::install_crypto_provider();
        let client = http_client()?;
        let resource = resource(config, instance_id);
        // Địa chỉ đưa vào bằng code được dùng nguyên văn, nên tự nối đường dẫn chuẩn
        // của từng tín hiệu (`/v1/traces`, `/v1/metrics`, `/v1/logs`).
        let exporter = SpanExporter::builder()
            .with_http()
            .with_endpoint(format!("{endpoint}/v1/traces"))
            .with_headers(header_map(config))
            .with_http_client(client.clone())
            .with_timeout(OTEL_EXPORTER_OTLP_TIMEOUT_DEFAULT)
            .build()
            .map_err(|error| cannot_create("trace", &error))?;
        let traces = SdkTracerProvider::builder()
            // Gom span thành lô và gửi ở thread nền: request không phải chờ việc gửi.
            .with_batch_exporter(exporter)
            .with_sampler(sampler(&config.sampler))
            .with_resource(resource.clone())
            .build();
        // Đọc `traceparent` của request đến theo chuẩn W3C Trace Context; chỉ nhận làm cha span khi người vận hành tin
        // bên gọi (`AUTOXIDE_OTEL_TRUST_TRACEPARENT`), không thì chỉ gắn link.
        opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());
        autoxide_kernel::host::telemetry::trust_caller_trace(config.trust_traceparent);
        let mut layers: Vec<BoxedLayer> =
            vec![Box::new(tracing_opentelemetry::layer().with_tracer(traces.tracer(SCOPE)))];

        let metrics = if config.export_metrics {
            let exporter = MetricExporter::builder()
                .with_http()
                .with_endpoint(format!("{endpoint}/v1/metrics"))
                .with_headers(header_map(config))
                .with_http_client(client.clone())
                .with_timeout(OTEL_EXPORTER_OTLP_TIMEOUT_DEFAULT)
                .build()
                .map_err(|error| cannot_create("metric", &error))?;
            // Thread nền đọc số đo theo chu kỳ rồi gửi một lô.
            let reader = PeriodicReader::builder(exporter)
                .with_interval(config.metric_export_interval)
                .build();
            let provider = SdkMeterProvider::builder()
                .with_reader(reader)
                .with_resource(resource.clone())
                .build();
            METER_PROVIDER.set(provider.clone()).map_err(|_| {
                TelemetryError("metric export is already running in this process".to_owned())
            })?;
            Some(provider)
        } else {
            None
        };

        let logs = if config.export_logs {
            let exporter = LogExporter::builder()
                .with_http()
                .with_endpoint(format!("{endpoint}/v1/logs"))
                .with_headers(header_map(config))
                .with_http_client(client.clone())
                .with_timeout(OTEL_EXPORTER_OTLP_TIMEOUT_DEFAULT)
                .build()
                .map_err(|error| cannot_create("log", &error))?;
            let provider = SdkLoggerProvider::builder()
                .with_batch_exporter(exporter)
                .with_resource(resource)
                .build();
            // Bỏ log của chính bộ gửi (thư viện OpenTelemetry và client HTTP của nó): gửi log về việc gửi log
            // sẽ thành vòng lặp không dứt.
            let layer = OpenTelemetryTracingBridge::new(&provider)
                .with_filter(filter_fn(|metadata| !from_exporter(metadata.target())));
            layers.push(Box::new(layer));
            Some(provider)
        } else {
            None
        };

        Ok(Some((layers, OtlpExport { traces, metrics, logs })))
    }

    /// Flushes the remaining spans, metrics and logs and stops. Call it outside the tokio runtime.
    pub fn shutdown(self) -> Result<(), TelemetryError> {
        // Tắt cả ba rồi mới báo lỗi: một tín hiệu lỗi không được làm mất dữ liệu của hai tín hiệu kia.
        let mut failures = Vec::new();
        if let Err(error) = self.traces.shutdown() {
            failures.push(format!("cannot flush traces: {error}"));
        }
        if let Some(metrics) = self.metrics
            && let Err(error) = metrics.shutdown()
        {
            failures.push(format!("cannot flush metrics: {error}"));
        }
        if let Some(logs) = self.logs
            && let Err(error) = logs.shutdown()
        {
            failures.push(format!("cannot flush logs: {error}"));
        }
        if failures.is_empty() { Ok(()) } else { Err(TelemetryError(failures.join("; "))) }
    }
}

/// The resource of everything exported: the SDK's own attributes (`telemetry.sdk.*`), then `OTEL_RESOURCE_ATTRIBUTES`,
/// then `service.name`, `service.version` and `service.instance.id`, a later one winning on the same key.
fn resource(config: &TraceConfig, instance_id: &str) -> Resource {
    // `builder_empty()` + bộ dò `telemetry.sdk.*`: `Resource::builder()` tự đọc `OTEL_RESOURCE_ATTRIBUTES` và
    // `OTEL_SERVICE_NAME` thẳng từ biến môi trường, bỏ qua cấu hình đã kiểm (file cấu hình, lỗi rõ lúc khởi động).
    Resource::builder_empty()
        .with_detector(Box::new(TelemetryResourceDetector))
        .with_attributes(
            config
                .resource_attributes
                .iter()
                .map(|(key, value)| KeyValue::new(key.clone(), value.clone())),
        )
        .with_service_name(config.service_name.clone())
        // `service.version` (semantic conventions): phiên bản của binary đang chạy.
        .with_attribute(KeyValue::new("service.version", env!("CARGO_PKG_VERSION")))
        // `service.instance.id`: mỗi tiến trình một giá trị, để nhiều pod gửi số đo cộng dồn không đè nhau.
        .with_attribute(KeyValue::new("service.instance.id", instance_id.to_owned()))
        .build()
}

/// The HTTP client of the three exporters. It never follows a redirect, so the OTLP headers (often an API key) are
/// sent only to the configured collector, never to another address or over plain `http://` after a redirect. Each
/// send times out after OpenTelemetry's default 10 seconds (until the response headers arrive); the exporters get the same value (`with_timeout`) as the
/// time after which no retry starts, so one batch takes at most about 20 seconds and `OTEL_EXPORTER_OTLP_TIMEOUT` has
/// no effect.
fn http_client() -> Result<reqwest::blocking::Client, TelemetryError> {
    // `reqwest::blocking` mang runtime tokio riêng: dựng nó bên trong một runtime khác thì panic. Dựng ở thread riêng như
    // thư viện OTLP tự làm, để an toàn dù `start` lỡ được gọi trong runtime. `Builder::spawn` trả lỗi thay vì panic khi
    // hệ điều hành không tạo được thread.
    std::thread::Builder::new()
        .name("otlp-client".to_owned())
        .spawn(|| client_builder().build())
        .map_err(|error| cannot_create("HTTP client thread for the", &error))?
        .join()
        .map_err(|_| {
            TelemetryError("the thread building the OTLP HTTP client panicked".to_owned())
        })?
        .map_err(|error| cannot_create("HTTP client for the", &error))
}

fn client_builder() -> reqwest::blocking::ClientBuilder {
    reqwest::blocking::Client::builder()
        .timeout(OTEL_EXPORTER_OTLP_TIMEOUT_DEFAULT)
        .redirect(reqwest::redirect::Policy::none())
}

fn cannot_create(signal: &str, error: &impl fmt::Display) -> TelemetryError {
    TelemetryError(format!("cannot create the OTLP {signal} exporter: {error}"))
}

/// Whether a log event comes from the export machinery itself.
fn from_exporter(target: &str) -> bool {
    ["opentelemetry", "reqwest", "hyper", "h2", "tower", "rustls"]
        .iter()
        .any(|prefix| target.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dia_chi_cau_hinh_nhan_thi_thu_vien_dung_duoc_bo_xuat() {
        // Địa chỉ mà kernel nhận (`config::trace`) thì thư viện OTLP cũng nhận: dựng được bộ xuất, không đợi `serve`.
        let client = client_builder().build().unwrap();
        for endpoint in [
            "http://[::1]:4318",
            "HTTPS://otel.example.com",
            "https://gw.example.com:8443/otlp",
            "http://127.0.0.1:4318",
        ] {
            SpanExporter::builder()
                .with_http()
                .with_endpoint(format!("{endpoint}/v1/traces"))
                .with_http_client(client.clone())
                .build()
                .unwrap_or_else(|error| panic!("{endpoint}: {error}"));
        }
    }

    #[test]
    fn client_khong_theo_redirect() {
        // Collector giả trả 307 sang đường khác (đường đó trả 200): client phải dừng ở 307, không mang header đi theo.
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let address = listener.local_addr().unwrap();
        let router = axum::Router::new()
            .route(
                "/v1/traces",
                axum::routing::post(|| async { axum::response::Redirect::temporary("/elsewhere") }),
            )
            .route("/elsewhere", axum::routing::post(|| async { "followed" }));
        runtime.spawn(async move { axum::serve(listener, router).await.unwrap() });
        // `no_proxy`: máy có `HTTP_PROXY` không làm test gửi qua proxy; mọi thứ khác đúng như client của bộ xuất.
        let response = client_builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(format!("http://{address}/v1/traces"))
            .header("api-key", "secret")
            .send()
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::TEMPORARY_REDIRECT);
    }

    #[test]
    fn resource_mang_thuoc_tinh_cau_hinh_va_ten_dich_vu_thang() {
        let config = TraceConfig::new(Some("http://collector:4318".to_owned()), "shop-api")
            .with_resource_attributes(vec![
                ("deployment.environment.name".to_owned(), "prod".to_owned()),
                ("service.name".to_owned(), "ignored".to_owned()),
            ]);
        let resource = resource(&config, "instance-1");
        let get = |key: &'static str| {
            resource.get(&opentelemetry::Key::new(key)).map(|value| value.to_string())
        };
        assert_eq!(get("deployment.environment.name").as_deref(), Some("prod"));
        assert_eq!(get("service.name").as_deref(), Some("shop-api"));
        assert_eq!(get("service.version").as_deref(), Some(env!("CARGO_PKG_VERSION")));
        assert_eq!(get("telemetry.sdk.language").as_deref(), Some("rust"));
        assert_eq!(get("service.instance.id").as_deref(), Some("instance-1"));
    }
}
