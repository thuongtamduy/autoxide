//! OpenTelemetry export configuration: traces (distributed tracing), and optionally metrics and logs, sent
//! to one collector over OTLP/HTTP.

use std::time::Duration;

use super::{ConfigReader, Invalid, Setting, parse_bool, parse_in_range};

// Hai biến này dùng tên chuẩn của OpenTelemetry để công cụ sẵn có nhận ra.
pub const OTLP_ENDPOINT: Setting = Setting::new(
    "OTEL_EXPORTER_OTLP_ENDPOINT",
    "Send traces (and, when turned on, metrics and logs) to this OpenTelemetry collector over OTLP/HTTP, \
     for example `http://localhost:4318`. When unset, nothing is exported (no traces, metrics or logs). Only `http://` is supported: \
     run a collector next to the server and let it forward over TLS.",
).stable()
.with_example("http://localhost:4318");

pub const SERVICE_NAME: Setting =
    Setting::new("OTEL_SERVICE_NAME", "Name under which this service appears in traces.")
        .stable()
        .with_default("autoxide");

// Metrics và log qua OTLP mặc định tắt: Prometheus `/metrics` và log ra stderr vẫn là đường chính; bật thêm
// khi người vận hành muốn mọi tín hiệu về một collector. Tên `AUTOXIDE_`: biến chuẩn `OTEL_METRICS_EXPORTER`
// / `OTEL_LOGS_EXPORTER` mặc định là `otlp` theo đặc tả, dùng lại tên đó mà mặc định tắt thì gây hiểu lầm.
pub const OTLP_METRICS: Setting = Setting::new(
    "AUTOXIDE_OTEL_METRICS",
    "Also send metrics to the collector in OTEL_EXPORTER_OTLP_ENDPOINT (OTLP/HTTP). The Prometheus \
     `/metrics` route (AUTOXIDE_HTTP_METRICS) is unaffected; both can be on.",
)
.with_default("false");

pub const OTLP_LOGS: Setting = Setting::new(
    "AUTOXIDE_OTEL_LOGS",
    "Also send logs to the collector in OTEL_EXPORTER_OTLP_ENDPOINT (OTLP/HTTP), linked to the \
     current trace. Logs still go to stderr as configured by AUTOXIDE_LOG_FORMAT.",
)
.with_default("false");

// Tên chuẩn của đặc tả OpenTelemetry (đơn vị mili giây), cùng mặc định 60 giây.
pub const METRIC_EXPORT_INTERVAL: Setting = Setting::new(
    "OTEL_METRIC_EXPORT_INTERVAL",
    "With AUTOXIDE_OTEL_METRICS=true: milliseconds between two metric exports.",
)
.with_default("60000");

// Mặc định không tin: `traceparent` của client lạ làm cha span thì người ngoài chọn được trace id (và cờ lấy mẫu) trong
// hệ thống trace của người vận hành. W3C Trace Context (§ Security considerations) và OpenTelemetry khuyên: bên gọi
// không tin được thì mở trace mới và chỉ gắn link tới ngữ cảnh của họ.
pub const TRUST_TRACEPARENT: Setting = Setting::new(
    "AUTOXIDE_OTEL_TRUST_TRACEPARENT",
    "Make a request's `traceparent` header the parent of its span, so the request joins the caller's trace. \
     Turn on only when every request comes through your own gateway or services, which set or strip the header. \
     Off: each request starts its own trace and only links to the caller's context, so outsiders cannot choose \
     trace ids or force sampling in your tracing backend.",
)
.with_default("false");

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TraceConfig {
    /// The collector base address (without `/v1/traces`); with `None`, nothing is exported.
    pub otlp_endpoint: Option<String>,
    pub service_name: String,
    /// Also export metrics to the collector (only with an `otlp_endpoint`).
    pub export_metrics: bool,
    /// Also export logs to the collector (only with an `otlp_endpoint`).
    pub export_logs: bool,
    /// Time between two metric exports.
    pub metric_export_interval: Duration,
    /// A request's `traceparent` becomes its span's parent; otherwise the span only links to it.
    pub trust_traceparent: bool,
}

impl TraceConfig {
    /// Traces sent to the collector at `otlp_endpoint` (none when `None`) under `service_name`; metrics and
    /// logs are not exported (see [`with_metrics`](Self::with_metrics) and [`with_logs`](Self::with_logs)).
    pub fn new(otlp_endpoint: Option<String>, service_name: impl Into<String>) -> Self {
        TraceConfig {
            otlp_endpoint,
            service_name: service_name.into(),
            export_metrics: false,
            export_logs: false,
            metric_export_interval: Duration::from_secs(60),
            trust_traceparent: false,
        }
    }

    /// Also export metrics, every `interval`.
    #[must_use]
    pub fn with_metrics(mut self, interval: Duration) -> Self {
        self.export_metrics = true;
        self.metric_export_interval = interval;
        self
    }

    /// Also export logs.
    #[must_use]
    pub fn with_logs(mut self) -> Self {
        self.export_logs = true;
        self
    }

    /// Trust the `traceparent` of incoming requests: it becomes the parent of the request's span.
    #[must_use]
    pub fn with_trusted_traceparent(mut self) -> Self {
        self.trust_traceparent = true;
        self
    }

    pub fn read(reader: &mut ConfigReader) -> Result<Self, Invalid> {
        let otlp_endpoint = reader.optional_with(&OTLP_ENDPOINT, |raw| {
            let host = raw.strip_prefix("http://").unwrap_or_default();
            if host.is_empty() || !raw.is_ascii() {
                return Err("must be an `http://host:port` URL. `https://` is not supported: \
                            point this at a local OpenTelemetry collector"
                    .to_owned());
            }
            Ok(raw.trim_end_matches('/').to_owned())
        });
        let service_name = reader.get::<String>(&SERVICE_NAME);
        let mut export_metrics = reader.get_with(&OTLP_METRICS, parse_bool);
        let mut export_logs = reader.get_with(&OTLP_LOGS, parse_bool);
        let mut trust_traceparent = reader.get_with(&TRUST_TRACEPARENT, parse_bool);
        // Từ 1 giây tới 1 giờ: ngắn hơn thì dồn tải lên collector, dài hơn thì số đo mất ý nghĩa.
        let interval_ms = reader
            .get_with(&METRIC_EXPORT_INTERVAL, |raw| parse_in_range(raw, 1_000u64, 3_600_000));
        // Bật metrics hay log mà không có collector: báo sai thay vì lặng lẽ không gửi gì.
        if matches!(&otlp_endpoint, Ok(None)) {
            if matches!(&export_metrics, Ok(true)) {
                export_metrics = reader.reject(
                    &OTLP_METRICS,
                    "needs OTEL_EXPORTER_OTLP_ENDPOINT: set the collector address, or turn this off",
                );
            }
            if matches!(&export_logs, Ok(true)) {
                export_logs = reader.reject(
                    &OTLP_LOGS,
                    "needs OTEL_EXPORTER_OTLP_ENDPOINT: set the collector address, or turn this off",
                );
            }
            if matches!(&trust_traceparent, Ok(true)) {
                trust_traceparent = reader.reject(
                    &TRUST_TRACEPARENT,
                    "needs OTEL_EXPORTER_OTLP_ENDPOINT: set the collector address, or turn this off",
                );
            }
        }
        Ok(TraceConfig {
            otlp_endpoint: otlp_endpoint?,
            service_name: service_name?,
            export_metrics: export_metrics?,
            export_logs: export_logs?,
            metric_export_interval: Duration::from_millis(interval_ms?),
            trust_traceparent: trust_traceparent?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ConfigSource;

    fn read(pairs: &[(&str, &str)]) -> Result<TraceConfig, String> {
        let source = ConfigSource::from_pairs(pairs.iter().copied());
        let mut reader = ConfigReader::new(&source);
        let config = TraceConfig::read(&mut reader);
        reader.finish(config).map(|(config, _)| config).map_err(|errors| errors.to_string())
    }

    #[test]
    fn mac_dinh_khong_xuat_trace() {
        let config = read(&[]).unwrap();
        assert_eq!(config.otlp_endpoint, None);
        assert_eq!(config.service_name, "autoxide");
        assert!(!config.export_metrics && !config.export_logs);
        assert_eq!(config.metric_export_interval, Duration::from_secs(60));
        assert!(!config.trust_traceparent, "client traceparent not trusted by default");
    }

    #[test]
    fn tin_traceparent_chi_khi_bat_va_co_collector() {
        let config = read(&[
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://collector:4318"),
            ("AUTOXIDE_OTEL_TRUST_TRACEPARENT", "true"),
        ])
        .unwrap();
        assert!(config.trust_traceparent);
        let message = read(&[("AUTOXIDE_OTEL_TRUST_TRACEPARENT", "true")]).unwrap_err();
        assert!(message.contains("AUTOXIDE_OTEL_TRUST_TRACEPARENT: needs"), "{message}");
    }

    #[test]
    fn bat_metrics_va_log_qua_otlp() {
        let config = read(&[
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://collector:4318"),
            ("AUTOXIDE_OTEL_METRICS", "true"),
            ("AUTOXIDE_OTEL_LOGS", "true"),
            ("OTEL_METRIC_EXPORT_INTERVAL", "15000"),
        ])
        .unwrap();
        assert!(config.export_metrics && config.export_logs);
        assert_eq!(config.metric_export_interval, Duration::from_secs(15));
    }

    #[test]
    fn bat_metrics_hay_log_ma_khong_co_collector_bi_tu_choi() {
        for name in ["AUTOXIDE_OTEL_METRICS", "AUTOXIDE_OTEL_LOGS"] {
            let message = read(&[(name, "true")]).unwrap_err();
            assert!(
                message.contains(&format!("{name}: needs OTEL_EXPORTER_OTLP_ENDPOINT")),
                "{name}: {message}"
            );
        }
    }

    #[test]
    fn chu_ky_xuat_metrics_ngoai_khoang_bi_tu_choi() {
        let message = read(&[("OTEL_METRIC_EXPORT_INTERVAL", "10")]).unwrap_err();
        assert!(message.contains("OTEL_METRIC_EXPORT_INTERVAL"), "{message}");
    }

    #[test]
    fn nhan_dia_chi_http_va_bo_dau_gach_cuoi() {
        let config = read(&[
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://collector:4318/"),
            ("OTEL_SERVICE_NAME", "shop-api"),
        ])
        .unwrap();
        assert_eq!(config.otlp_endpoint.as_deref(), Some("http://collector:4318"));
        assert_eq!(config.service_name, "shop-api");
    }

    #[test]
    fn https_va_dia_chi_la_bi_tu_choi_kem_cach_sua() {
        for endpoint in ["https://otel.example.com", "collector:4318", "http://"] {
            let message = read(&[("OTEL_EXPORTER_OTLP_ENDPOINT", endpoint)]).unwrap_err();
            assert!(
                message.contains("OTEL_EXPORTER_OTLP_ENDPOINT: must be an `http://host:port` URL"),
                "{endpoint}: {message}"
            );
        }
    }
}
