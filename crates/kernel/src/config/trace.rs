//! OpenTelemetry export configuration: traces (distributed tracing), and optionally metrics and logs, sent
//! to one collector over OTLP/HTTP.

use std::time::Duration;

use super::{ConfigReader, Invalid, Setting, parse_bool, parse_in_range};

// Hai biến này dùng tên chuẩn của OpenTelemetry để công cụ sẵn có nhận ra.
pub const OTLP_ENDPOINT: Setting = Setting::new(
    "OTEL_EXPORTER_OTLP_ENDPOINT",
    "Send traces (and, when turned on, metrics and logs) to this OpenTelemetry collector over OTLP/HTTP, \
     for example `http://localhost:4318` or `https://otel.example.com`. When unset, nothing is exported (no traces, metrics \
     or logs). `https://` checks the collector's certificate against the operating system's trust store.",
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

// Tên và giá trị theo đặc tả OpenTelemetry (SDK environment variables): công cụ và người vận hành đã quen.
pub const TRACES_SAMPLER: Setting = Setting::new(
    "OTEL_TRACES_SAMPLER",
    "Which traces are recorded: `always_on`, `always_off`, `traceidratio` (a fraction, see \
     OTEL_TRACES_SAMPLER_ARG), or the same behind `parentbased_` (follow the caller's decision when there is \
     one; `parentbased_always_on`, `parentbased_always_off`, `parentbased_traceidratio`). Standard OpenTelemetry \
     variable. Only with OTEL_EXPORTER_OTLP_ENDPOINT.",
)
.with_default("parentbased_always_on");

pub const TRACES_SAMPLER_ARG: Setting = Setting::new(
    "OTEL_TRACES_SAMPLER_ARG",
    "With a `traceidratio` sampler: the fraction of traces recorded, from 0 to 1 (`0.1` records one in ten). \
     Default 1. Standard OpenTelemetry variable.",
)
.with_example("0.1");

pub const OTLP_HEADERS: Setting = Setting::new(
    "OTEL_EXPORTER_OTLP_HEADERS",
    "Extra HTTP headers sent with every export to the collector, such as an API key for a hosted backend: \
     `name=value` pairs separated by commas (`api-key=abc,tenant=prod`); a value may use `%XX` escapes. Standard \
     OpenTelemetry variable.",
)
// Thường chứa khoá API của dịch vụ nhận trace.
.secret()
.with_example("api-key=<key>");

// Tên chuẩn OpenTelemetry. Đọc ở đây (không để SDK tự đọc biến môi trường) để giá trị trong file cấu hình cũng có hiệu
// lực và chuỗi sai bị báo cùng mọi lỗi cấu hình lúc khởi động.
pub const RESOURCE_ATTRIBUTES: Setting = Setting::new(
    "OTEL_RESOURCE_ATTRIBUTES",
    "Attributes added to the resource of every exported trace, metric and log, to tell deployments apart: \
     `key=value` pairs separated by commas (`deployment.environment.name=prod,service.namespace=shop`); a value may \
     use `%XX` escapes. `service.name` always comes from OTEL_SERVICE_NAME (default `autoxide`), so one given here is \
     ignored. Standard OpenTelemetry variable.",
)
.with_example("deployment.environment.name=prod");

/// Which traces are recorded ([`TraceConfig::sampler`]).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum TraceSampler {
    /// Every trace.
    AlwaysOn,
    /// No trace.
    AlwaysOff,
    /// A fraction (0 to 1) of traces, decided by the trace id.
    Ratio(f64),
    /// The caller's decision when the request carries one; otherwise the inner sampler.
    ParentBased(Box<TraceSampler>),
}

// `f64` không có `Eq` vì NaN; cấu hình đọc vào chỉ nhận số từ 0 tới 1 nên không bao giờ có NaN.
impl Eq for TraceSampler {}

impl TraceSampler {
    fn parse(name: &str, ratio: f64) -> Result<Self, String> {
        match name.to_ascii_lowercase().as_str() {
            "always_on" => Ok(Self::AlwaysOn),
            "always_off" => Ok(Self::AlwaysOff),
            "traceidratio" => Ok(Self::Ratio(ratio)),
            "parentbased_always_on" => Ok(Self::ParentBased(Box::new(Self::AlwaysOn))),
            "parentbased_always_off" => Ok(Self::ParentBased(Box::new(Self::AlwaysOff))),
            "parentbased_traceidratio" => Ok(Self::ParentBased(Box::new(Self::Ratio(ratio)))),
            _ => Err("must be one of always_on, always_off, traceidratio, parentbased_always_on, \
                      parentbased_always_off, parentbased_traceidratio"
                .to_owned()),
        }
    }
}

/// Splits `name=value,name2=value2` (OpenTelemetry's header list) into pairs. A value may carry `%XX` escapes: they are
/// checked here but kept as written, because the exporter decodes them itself (decoding twice would corrupt a value
/// that contains a literal `%`).
fn parse_headers(raw: &str) -> Result<Vec<(String, String)>, String> {
    let mut headers = Vec::new();
    for pair in raw.split(',').map(str::trim).filter(|pair| !pair.is_empty()) {
        let Some((name, value)) = pair.split_once('=') else {
            return Err("must be `name=value` pairs separated by commas".to_owned());
        };
        let name = name.trim();
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_graphic() && b != b':') {
            return Err("a header name is empty or has characters that are not allowed".to_owned());
        }
        let value = value.trim();
        percent_decode(value)?;
        headers.push((name.to_owned(), value.to_owned()));
    }
    Ok(headers)
}

/// Splits `key=value,key2=value2` (OpenTelemetry's resource attribute list) into pairs, `%XX` escapes of the values
/// decoded (the SDK does not decode attributes it is handed).
fn parse_attributes(raw: &str) -> Result<Vec<(String, String)>, String> {
    let mut attributes: Vec<(String, String)> = Vec::new();
    for pair in raw.split(',').map(str::trim).filter(|pair| !pair.is_empty()) {
        let Some((key, value)) = pair.split_once('=') else {
            return Err(format!("`{pair}` is not a `key=value` pair; separate pairs with commas"));
        };
        let key = key.trim();
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(format!(
                "`{pair}`: the key is empty or has spaces or non-ASCII characters"
            ));
        }
        let value =
            percent_decode(value.trim()).map_err(|problem| format!("`{key}`: {problem}"))?;
        // Khoá lặp lại: giá trị sau thắng, như SDK của OpenTelemetry.
        attributes.retain(|(existing, _)| existing != key);
        attributes.push((key.to_owned(), value));
    }
    Ok(attributes)
}

fn percent_decode(value: &str) -> Result<String, String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            // Kiểm đúng hai chữ số hex: `from_str_radix` còn nhận dấu `+` đứng đầu (`%+1`).
            let hex = value
                .get(index + 1..index + 3)
                .filter(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))
                .and_then(|hex| u8::from_str_radix(hex, 16).ok());
            let Some(byte) = hex else {
                return Err("a `%` in a value must be followed by two hex digits".to_owned());
            };
            decoded.push(byte);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).map_err(|_| "a value is not valid UTF-8".to_owned())
}

#[derive(Clone, PartialEq, Eq)]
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
    /// Which traces are recorded (`OTEL_TRACES_SAMPLER`).
    pub sampler: TraceSampler,
    /// Extra headers on every export request (`OTEL_EXPORTER_OTLP_HEADERS`); values are secrets.
    pub headers: Vec<(String, String)>,
    /// Extra resource attributes (`OTEL_RESOURCE_ATTRIBUTES`), values decoded, in the order written.
    pub resource_attributes: Vec<(String, String)>,
}

// Viết tay (không `derive`): `headers` chứa secret (API key của backend), `{config:?}` trong log không được in ra.
impl std::fmt::Debug for TraceConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let header_names: Vec<&str> = self.headers.iter().map(|(name, _)| name.as_str()).collect();
        f.debug_struct("TraceConfig")
            .field("otlp_endpoint", &self.otlp_endpoint)
            .field("service_name", &self.service_name)
            .field("export_metrics", &self.export_metrics)
            .field("export_logs", &self.export_logs)
            .field("metric_export_interval", &self.metric_export_interval)
            .field("trust_traceparent", &self.trust_traceparent)
            .field("sampler", &self.sampler)
            .field("headers", &format_args!("{header_names:?} (values hidden)"))
            .field("resource_attributes", &self.resource_attributes)
            .finish()
    }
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
            sampler: TraceSampler::ParentBased(Box::new(TraceSampler::AlwaysOn)),
            headers: Vec::new(),
            resource_attributes: Vec::new(),
        }
    }

    /// Add these attributes to the resource of everything exported.
    #[must_use]
    pub fn with_resource_attributes(mut self, attributes: Vec<(String, String)>) -> Self {
        self.resource_attributes = attributes;
        self
    }

    /// Record only the traces `sampler` selects.
    #[must_use]
    pub fn with_sampler(mut self, sampler: TraceSampler) -> Self {
        self.sampler = sampler;
        self
    }

    /// Send these headers with every export request.
    #[must_use]
    pub fn with_headers(mut self, headers: Vec<(String, String)>) -> Self {
        self.headers = headers;
        self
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

    pub fn read(reader: &mut ConfigReader) -> Result<Self, Invalid> {
        // Bộ xuất tự nối các đường này vào địa chỉ collector.
        const SIGNAL_PATHS: [&str; 3] = ["/v1/traces", "/v1/metrics", "/v1/logs"];
        let otlp_endpoint = reader.optional_with(&OTLP_ENDPOINT, |raw| {
            // `https://`: TLS bằng rustls + `aws-lc-rs` như mọi kết nối ra ngoài (`security/tls.rs`). Bộ xuất nối thêm
            // `/v1/<tín hiệu>` vào chuỗi này, nên query / fragment làm request đi nhầm đường; user:password thì lọt vào
            // thông báo lỗi của thư viện. `Url::parse` tự cắt khoảng trắng hai đầu, nên từ chối khoảng trắng trước.
            let raw = raw.trim_end_matches('/');
            // `Url::parse` còn sửa hộ `https:///host` và `\` thành địa chỉ hợp lệ, nhưng thư viện OTLP đọc nguyên chuỗi
            // (host rỗng): yêu cầu host đứng ngay sau `://`.
            let valid = raw.is_ascii()
                && !raw.contains(|c: char| c.is_whitespace() || c == '\\')
                && raw.split_once("://").is_some_and(|(_, rest)| !rest.starts_with('/'))
                && url::Url::parse(raw).is_ok_and(|url| {
                    matches!(url.scheme(), "http" | "https")
                        && url.host_str().is_some_and(|host| !host.is_empty())
                        && url.username().is_empty()
                        && url.password().is_none()
                        && url.query().is_none()
                        && url.fragment().is_none()
                })
                // Đúng phép kiểm thư viện OTLP sẽ chạy (`http::Uri` của địa chỉ đã nối đường dẫn tín hiệu): chuỗi `url`
                // nhận mà `http` từ chối thì báo ngay ở đây, không đợi `serve` dừng lúc khởi động.
                && format!("{raw}/v1/traces").parse::<axum::http::Uri>().is_ok()
                // Địa chỉ của collector, không phải của một tín hiệu: bộ xuất tự nối `/v1/traces`, `/v1/metrics`…
                && !SIGNAL_PATHS.iter().any(|signal| raw.ends_with(signal));
            if !valid {
                return Err("must be an `http://host[:port]` or `https://host[:port]` URL of an OpenTelemetry collector \
                            (a path prefix is allowed, without `/v1/<signal>`; no user, query or fragment; \
                            ASCII only: write an international domain name in its `xn--` form and percent-encode the path)"
                    .to_owned());
            }
            Ok(raw.to_owned())
        });
        let service_name = reader.get::<String>(&SERVICE_NAME);
        let mut export_metrics = reader.get_with(&OTLP_METRICS, parse_bool);
        let mut export_logs = reader.get_with(&OTLP_LOGS, parse_bool);
        let mut trust_traceparent = reader.get_with(&TRUST_TRACEPARENT, parse_bool);
        let ratio = reader.optional_with(&TRACES_SAMPLER_ARG, |raw| match raw.parse::<f64>() {
            Ok(ratio) if (0.0..=1.0).contains(&ratio) => Ok(ratio),
            _ => Err("must be a number from 0 to 1".to_owned()),
        });
        let sampler = reader.get_with(&TRACES_SAMPLER, |name| {
            // Sai ARG đã được báo ở trên; ở đây chỉ cần giá trị để dựng bộ lấy mẫu.
            TraceSampler::parse(name, ratio.as_ref().ok().copied().flatten().unwrap_or(1.0))
        });
        let headers = reader.optional_with(&OTLP_HEADERS, parse_headers);
        let resource_attributes = reader.optional_with(&RESOURCE_ATTRIBUTES, parse_attributes);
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
            sampler: sampler?,
            headers: headers?.unwrap_or_default(),
            resource_attributes: resource_attributes?.unwrap_or_default(),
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
    fn bo_lay_mau_va_header_theo_chuan_opentelemetry() {
        let config = read(&[]).unwrap();
        assert_eq!(config.sampler, TraceSampler::ParentBased(Box::new(TraceSampler::AlwaysOn)));
        assert!(config.headers.is_empty());

        let config = read(&[
            ("OTEL_TRACES_SAMPLER", "traceidratio"),
            ("OTEL_TRACES_SAMPLER_ARG", "0.25"),
            ("OTEL_EXPORTER_OTLP_HEADERS", "api-key=a%20b, tenant=prod"),
        ])
        .unwrap();
        assert_eq!(config.sampler, TraceSampler::Ratio(0.25));
        assert_eq!(
            config.headers,
            [("api-key".to_owned(), "a%20b".to_owned()), ("tenant".to_owned(), "prod".to_owned())]
        );
        assert_eq!(
            read(&[("OTEL_TRACES_SAMPLER", "parentbased_traceidratio")]).unwrap().sampler,
            TraceSampler::ParentBased(Box::new(TraceSampler::Ratio(1.0)))
        );

        let message = read(&[("OTEL_TRACES_SAMPLER", "sometimes")]).unwrap_err();
        assert!(message.contains("OTEL_TRACES_SAMPLER"), "{message}");
        let message = read(&[("OTEL_TRACES_SAMPLER_ARG", "2")]).unwrap_err();
        assert!(message.contains("from 0 to 1"), "{message}");
        let message = read(&[("OTEL_EXPORTER_OTLP_HEADERS", "key-without-value")]).unwrap_err();
        assert!(message.contains("name=value"), "{message}");
        // Debug che giá trị header (log `{config:?}` không lộ API key), vẫn cho thấy tên header.
        let printed =
            format!("{:?}", read(&[("OTEL_EXPORTER_OTLP_HEADERS", "api-key=hunter2")]).unwrap());
        assert!(printed.contains("api-key") && !printed.contains("hunter2"), "{printed}");
        // Giá trị header là secret: không nằm trong thông báo lỗi.
        let message = read(&[("OTEL_EXPORTER_OTLP_HEADERS", "k=%zz-hunter2")]).unwrap_err();
        assert!(!message.contains("hunter2"), "{message}");
    }

    #[test]
    fn thuoc_tinh_resource_theo_chuan_opentelemetry() {
        assert!(read(&[]).unwrap().resource_attributes.is_empty());
        let config = read(&[(
            "OTEL_RESOURCE_ATTRIBUTES",
            "deployment.environment.name=prod, service.namespace=shop%20vn,region=a,region=b",
        )])
        .unwrap();
        assert_eq!(
            config.resource_attributes,
            [
                ("deployment.environment.name".to_owned(), "prod".to_owned()),
                ("service.namespace".to_owned(), "shop vn".to_owned()),
                ("region".to_owned(), "b".to_owned()),
            ]
        );
        for (raw, expected) in [
            ("prod", "not a `key=value` pair"),
            ("=x", "the key is empty"),
            ("k=%z1", "two hex digits"),
        ] {
            let message = read(&[("OTEL_RESOURCE_ATTRIBUTES", raw)]).unwrap_err();
            assert!(
                message.contains("OTEL_RESOURCE_ATTRIBUTES") && message.contains(expected),
                "{raw}: {message}"
            );
        }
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
    fn https_duoc_nhan() {
        let config = read(&[("OTEL_EXPORTER_OTLP_ENDPOINT", "https://otel.example.com/")]).unwrap();
        assert_eq!(config.otlp_endpoint.as_deref(), Some("https://otel.example.com"));
        // Collector sau một đường dẫn tiền tố của reverse proxy.
        let config =
            read(&[("OTEL_EXPORTER_OTLP_ENDPOINT", "https://gw.example.com:8443/otlp/")]).unwrap();
        assert_eq!(config.otlp_endpoint.as_deref(), Some("https://gw.example.com:8443/otlp"));
        for endpoint in ["http://[::1]:4318", "HTTPS://otel.example.com", "http://127.0.0.1:4318"] {
            let config = read(&[("OTEL_EXPORTER_OTLP_ENDPOINT", endpoint)]).unwrap();
            assert_eq!(config.otlp_endpoint.as_deref(), Some(endpoint));
        }
    }

    #[test]
    fn dia_chi_la_bi_tu_choi_kem_cach_sua() {
        for endpoint in [
            "collector:4318",
            "http://",
            "https://",
            "https:///",
            "http:////",
            "https:///collector",
            "https:\\\\collector",
            "https://:443",
            "http://collector:abc",
            "https://user:pw@collector",
            "http://collector:4318?x=1",
            "https://collector#frag",
            "https://?",
            "https://#",
            "https://@",
            "https://col lector",
            "http://h/a<b>",
            "http://%41.com",
            "\u{1}http://h",
            "http://h/a\u{1}b",
            "http://collector:4318/v1/traces",
            "https://collector/v1/metrics/",
            "ftp://collector",
            "https://cộng.vn",
        ] {
            let message = read(&[("OTEL_EXPORTER_OTLP_ENDPOINT", endpoint)]).unwrap_err();
            assert!(
                message.contains(
                    "OTEL_EXPORTER_OTLP_ENDPOINT: must be an `http://host[:port]` or `https://host[:port]` URL"
                ),
                "{endpoint}: {message}"
            );
        }
    }
}
