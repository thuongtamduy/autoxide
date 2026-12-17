//! The program's logs.
//!
//! Code everywhere logs with the `tracing` macros (`tracing::info!(…)`,
//! `tracing::error!(…)`), with named fields instead of string concatenation:
//!
//! ```
//! let user_id = 7;
//! tracing::info!(user_id, "password changed");
//! ```
//!
//! In the JSON format, an event inside a span that OpenTelemetry exports carries `trace_id` and `span_id`, so a log
//! line joins its trace without `AUTOXIDE_OTEL_LOGS`.
//!
//! This file decides where logs go and what they look like: to **stderr** (stdout is reserved for
//! command output, e.g. `autoxide openapi`), as text for people or JSON for
//! collectors, filtered by the configured directives (a default level and levels per target).
//!
//! Do NOT log secrets, passwords, tokens or whole request bodies.

use std::fmt;

use opentelemetry::trace::TraceContextExt as _;
use tracing::level_filters::LevelFilter;
use tracing::{Event, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::fmt::format::{Format, Json, Writer};
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::registry::Registry;

use autoxide_kernel::host::config::{LogConfig, LogFilter, LogFormat, LogLevel};

/// Error when enabling logging.
#[derive(Debug)]
pub struct LogError(String);

impl fmt::Display for LogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "logging: {}", self.0)
    }
}

impl std::error::Error for LogError {}

/// A boxed log-processing layer, so layers of different types can be collected into one list.
pub type BoxedLayer = Box<dyn Layer<Registry> + Send + Sync>;

/// Enables logging for the whole process, writing to stderr. Call once at startup; a second call
/// is an error. `extra` holds additional layers (e.g. exporting traces to OpenTelemetry).
pub fn init(config: &LogConfig, extra: Vec<BoxedLayer>) -> Result<(), LogError> {
    tracing::subscriber::set_global_default(subscriber(config, std::io::stderr, extra))
        .map_err(|error| LogError(error.to_string()))
}

/// Builds a log subscriber that writes to `writer`. Split from [`init`] so tests can capture the log content
/// without touching process-wide configuration.
pub fn subscriber<W>(
    config: &LogConfig,
    writer: W,
    extra: Vec<BoxedLayer>,
) -> impl Subscriber + Send + Sync
where
    // "Với mọi vòng đời `'a`, `W` tạo được một nơi ghi": đòi hỏi của thư viện để
    // mỗi dòng log mượn nơi ghi trong thời gian ngắn.
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    let format: BoxedLayer = match config.format {
        // Mỗi dòng một đối tượng: các trường của sự kiện nằm ở cấp cao nhất, kèm
        // các trường của span hiện tại (vd request id).
        LogFormat::Json => Box::new(
            tracing_subscriber::fmt::layer()
                .json()
                .event_format(WithTraceIds(
                    Format::default()
                        .json()
                        .flatten_event(true)
                        .with_current_span(true)
                        .with_span_list(false),
                ))
                .with_writer(writer),
        ),
        // `LogFormat::Text`, và dạng kernel thêm sau này (enum `#[non_exhaustive]`) tới khi crate này biết nó.
        // Không màu: log thường đi vào file hoặc máy thu gom, mã màu chỉ là rác.
        _ => Box::new(tracing_subscriber::fmt::layer().with_ansi(false).with_writer(writer)),
    };
    let mut layers = vec![format];
    layers.extend(extra);
    // Lọc theo đích (crate / module) áp cho mọi lớp, kể cả lớp gửi log và trace qua OTLP.
    Registry::default().with(layers).with(targets(&config.filter))
}

// `Targets` (không phải `EnvFilter`): đúng cú pháp `mức,đích=mức` kernel đã kiểm, không kéo thêm thư viện regex.
fn targets(filter: &LogFilter) -> Targets {
    Targets::new().with_default(level_filter(filter.default)).with_targets(
        filter.targets.iter().map(|(target, level)| (target.clone(), level_filter(*level))),
    )
}

/// Dạng JSON của thư viện, thêm `trace_id` và `span_id` (hex, như trong trace gửi đi) vào đầu mỗi dòng khi sự kiện nằm
/// trong một span của OpenTelemetry — nối được dòng log với trace mà không cần bật `AUTOXIDE_OTEL_LOGS`. Không có span
/// OpenTelemetry (chưa cấu hình OTLP) thì dòng log giữ nguyên.
struct WithTraceIds(Format<Json>);

impl<S, N> FormatEvent<S, N> for WithTraceIds
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'writer> FormatFields<'writer> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        // Không dùng `tracing::Span::current()`: trong lúc `tracing` đang gọi lớp ghi log thì nó trả về "không có
        // span". Lớp OpenTelemetry gắn context của span vào thread khi vào span (`with_context_activation`, mặc định
        // bật), nên đọc context hiện tại của thread.
        let span_context = opentelemetry::Context::current().span().span_context().clone();
        if !span_context.is_valid() {
            return self.0.format_event(ctx, writer, event);
        }
        // Dạng JSON của thư viện luôn mở bằng `{` và có ít nhất một trường (thời gian, mức): ghép hai id ngay sau
        // dấu `{` thay vì tự dựng lại cả dòng.
        let mut line = String::new();
        self.0.format_event(ctx, Writer::new(&mut line), event)?;
        match line.strip_prefix('{') {
            Some(rest) => {
                write!(
                    writer,
                    "{{\"trace_id\":\"{}\",\"span_id\":\"{}\",{rest}",
                    span_context.trace_id(),
                    span_context.span_id()
                )
            }
            None => writer.write_str(&line),
        }
    }
}

fn level_filter(level: LogLevel) -> LevelFilter {
    match level {
        LogLevel::Trace => LevelFilter::TRACE,
        LogLevel::Debug => LevelFilter::DEBUG,
        LogLevel::Info => LevelFilter::INFO,
        LogLevel::Warn => LevelFilter::WARN,
        LogLevel::Error => LevelFilter::ERROR,
        LogLevel::Off => LevelFilter::OFF,
        // `LogLevel` là `non_exhaustive`: mức mới mà host chưa biết thì ghi như mặc định của kernel.
        _ => LevelFilter::INFO,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// A place that writes logs into memory, so tests can read them back.
    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);

    impl Buffer {
        fn text(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    impl std::io::Write for Buffer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for Buffer {
        type Writer = Buffer;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    /// Runs `emit` with a log subscriber built from `config`; returns what was written.
    fn capture(config: LogConfig, emit: impl FnOnce()) -> String {
        let buffer = Buffer::default();
        tracing::subscriber::with_default(subscriber(&config, buffer.clone(), Vec::new()), emit);
        buffer.text()
    }

    #[test]
    fn dang_chu_co_muc_noi_ghi_thong_diep_va_truong() {
        let config = LogConfig::new(LogFilter::level(LogLevel::Info), LogFormat::Text);

        let output = capture(config, || tracing::info!(user_id = 7, "password changed"));

        assert!(output.contains(" INFO "), "{output}");
        assert!(output.contains("password changed"), "{output}");
        assert!(output.contains("user_id=7"), "{output}");
        // Không có mã màu.
        assert!(!output.contains('\u{1b}'), "{output:?}");
    }

    #[test]
    fn dang_json_moi_dong_mot_doi_tuong_kem_truong_cua_span() {
        let config = LogConfig::new(LogFilter::level(LogLevel::Info), LogFormat::Json);

        let output = capture(config, || {
            let span = tracing::info_span!("request", request_id = "abc");
            let _inside = span.enter();
            tracing::warn!(attempts = 3, "login throttled");
        });

        let lines: Vec<&str> = output.lines().collect();
        assert_eq!(lines.len(), 1, "{output}");
        let entry: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(entry["level"], "WARN");
        assert_eq!(entry["message"], "login throttled");
        assert_eq!(entry["attempts"], 3);
        assert_eq!(entry["span"]["request_id"], "abc");
        assert!(entry["timestamp"].is_string(), "{entry}");
    }

    #[test]
    fn dang_json_co_trace_id_va_span_id_khop_span_opentelemetry() {
        use opentelemetry::trace::TracerProvider as _;
        let provider = opentelemetry_sdk::trace::SdkTracerProvider::builder().build();
        let layer: BoxedLayer =
            Box::new(tracing_opentelemetry::layer().with_tracer(provider.tracer("test")));
        let buffer = Buffer::default();
        let config = LogConfig::new(LogFilter::level(LogLevel::Info), LogFormat::Json);
        let mut expected = None;
        tracing::subscriber::with_default(subscriber(&config, buffer.clone(), vec![layer]), || {
            let span = tracing::info_span!("request", request_id = "abc");
            let _inside = span.enter();
            use tracing_opentelemetry::OpenTelemetrySpanExt as _;
            expected = Some(span.context().span().span_context().clone());
            tracing::info!("handled");
        });

        let expected = expected.unwrap();
        let output = buffer.text();
        let entry: serde_json::Value = serde_json::from_str(output.trim()).unwrap();
        assert!(expected.is_valid());
        assert_eq!(entry["trace_id"], expected.trace_id().to_string(), "{output}");
        assert_eq!(entry["span_id"], expected.span_id().to_string(), "{output}");
        assert_eq!(entry["message"], "handled");
        assert_eq!(entry["span"]["request_id"], "abc");
    }

    #[test]
    fn muc_thap_hon_cau_hinh_bi_bo() {
        let config = LogConfig::new(LogFilter::level(LogLevel::Warn), LogFormat::Text);

        let output = capture(config, || {
            tracing::debug!("debug detail");
            tracing::info!("routine");
            tracing::warn!("worth a look");
            tracing::error!("broken");
        });

        assert!(!output.contains("debug detail") && !output.contains("routine"), "{output}");
        assert!(output.contains("worth a look") && output.contains("broken"), "{output}");
    }

    #[test]
    fn loc_theo_tung_dich() {
        let filter = LogFilter::level(LogLevel::Info)
            .with_target("autoxide_notes", LogLevel::Debug)
            .with_target("hyper", LogLevel::Warn);
        let config = LogConfig::new(filter, LogFormat::Text);

        let output = capture(config, || {
            tracing::debug!(target: "autoxide_notes::service", "note detail");
            tracing::debug!(target: "autoxide_files", "file detail");
            tracing::info!(target: "hyper::client", "connection pooled");
            tracing::warn!(target: "hyper::client", "connection reset");
            tracing::info!(target: "autoxide_files", "file stored");
        });

        assert!(output.contains("note detail") && output.contains("file stored"), "{output}");
        assert!(output.contains("connection reset"), "{output}");
        assert!(
            !output.contains("file detail") && !output.contains("connection pooled"),
            "{output}"
        );
    }
}
