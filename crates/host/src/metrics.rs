//! Metrics in Prometheus format.
//!
//! Code anywhere records measurements with the macros of the `metrics` library:
//!
//! ```
//! metrics::counter!("notes_created_total").increment(1);
//! ```
//!
//! A module's metric names carry the prefix `<module>_`. Labels accept only values
//! from a SMALL, fixed set (method, route pattern, status code): each combination
//! of labels is a separate series in memory, so do NOT use an ID, email or raw
//! path as a label.
//!
//! Besides the HTTP measurements, `/metrics` carries `autoxide_build_info{version}` (always 1), `process_start_time_seconds`
//! and, on Linux, `process_resident_memory_bytes`, `process_virtual_memory_bytes`, `process_cpu_seconds_total`,
//! `process_open_fds` and `process_max_fds`, refreshed every 5 seconds.
//!
//! Until [`Metrics::install`] is called, the macros above do nothing. [`router`] serves what was collected at
//! `/metrics` on a port of its own (`AUTOXIDE_HTTP_METRICS_ADDRESS`); the kernel's HTTP layer records `http_requests_total` and `http_request_duration_seconds`. When
//! given an OpenTelemetry meter, the same measurements are also exported over OTLP.

mod otlp;
mod process;

use std::fmt;
use std::time::Duration;

use autoxide_kernel::http::{State, endpoint};
use axum::http::header;
use axum::response::IntoResponse;
use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};
use opentelemetry::metrics::Meter;

/// Content type of the Prometheus text format.
const PROMETHEUS_CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// Boundaries of the time-measurement buckets (seconds), from 5 ms to 10 seconds.
const DURATION_BUCKETS: [f64; 11] = [0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0];

/// Error when enabling metrics.
#[derive(Debug)]
pub struct MetricsError(String);

impl fmt::Display for MetricsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "metrics: {}", self.0)
    }
}

impl std::error::Error for MetricsError {}

/// The process's metrics collector. Cheap to `Clone`.
#[derive(Clone)]
pub struct Metrics {
    handle: PrometheusHandle,
}

impl Metrics {
    /// Enables metrics collection for the whole process. Call it once at startup; a second call is an error.
    ///
    /// With `otlp` (from [`telemetry::otlp_meter`](crate::telemetry::otlp_meter)), every measurement is also
    /// recorded on that OpenTelemetry meter, which exports it to the collector.
    pub fn install(otlp: Option<Meter>) -> Result<Self, MetricsError> {
        let recorder = PrometheusBuilder::new()
            .set_buckets(&DURATION_BUCKETS)
            .map_err(|error| MetricsError(error.to_string()))?
            .build_recorder();
        let handle = recorder.handle();
        let installed = match otlp {
            None => metrics::set_global_recorder(recorder).map_err(|error| error.to_string()),
            Some(meter) => {
                metrics::set_global_recorder(otlp::Fanout::new(recorder, meter, &DURATION_BUCKETS))
                    .map_err(|error| error.to_string())
            }
        };
        installed.map_err(MetricsError)?;
        process::describe_once();
        process::refresh();
        Ok(Metrics { handle })
    }

    /// All current metrics, in Prometheus text format.
    pub fn render(&self) -> String {
        self.handle.render()
    }

    /// Runs the collector's periodic maintenance (aggregating histogram data) in a background task,
    /// so memory does not grow when nobody reads `/metrics`. Must be called from inside the tokio
    /// runtime.
    pub fn spawn_upkeep(&self) {
        let handle = self.handle.clone();
        tokio::spawn(async move {
            let mut ticks = tokio::time::interval(Duration::from_secs(5));
            loop {
                ticks.tick().await;
                handle.run_upkeep();
                // Đọc `/proc` là việc nhanh nhưng chặn: nhịp 5 giây là đủ cho số đo tiến trình.
                process::refresh();
            }
        });
    }
}

impl fmt::Debug for Metrics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Metrics").finish_non_exhaustive()
    }
}

/// The `/metrics` route alone, for a port of its own (`AUTOXIDE_HTTP_METRICS_ADDRESS`): nothing else is served there,
/// so it carries no API documentation and none of the API's layers.
pub fn router(metrics: Metrics) -> axum::Router {
    axum::Router::new().route("/metrics", axum::routing::get(scrape)).with_state(metrics)
}

/// Metrics in the Prometheus text format.
///
/// Includes `http_requests_total` (by method, route and status) and
/// `http_request_duration_seconds`. Served only when enabled in the configuration.
#[endpoint(
    get,
    path = "/metrics",
    // Không đăng nhập: máy thu số đo gọi; chỉ có khi bật `AUTOXIDE_HTTP_METRICS`.
    public,
    tag = "health",
    operation_id = "metrics",
    responses((status = 200, description = "Current metrics.", body = String, content_type = "text/plain"))
)]
// Kiểu trả về ghi rõ `Response` thay vì `impl IntoResponse`: Rust 1.99 (MSRV) không suy ra được kiểu khi
// handler đi qua macro `#[endpoint]`.
async fn scrape(State(metrics): State<Metrics>) -> axum::response::Response {
    ([(header::CONTENT_TYPE, PROMETHEUS_CONTENT_TYPE)], metrics.render()).into_response()
}
