//! Bridges the `metrics` macros to OpenTelemetry instruments, so the same measurements also reach an OTLP
//! collector.
//!
//! Code records with `metrics::counter!(…)` and friends; the process has ONE global recorder. When OTLP
//! metrics are on, that recorder is a [`Fanout`]: every measurement goes to the Prometheus recorder (served at
//! `/metrics`) AND to an OpenTelemetry instrument of the same name and labels.

// Tự viết (~150 dòng) thay vì thêm một crate cầu nối: `metrics` chỉ có ba loại đo, mỗi loại ánh xạ thẳng sang
// một instrument của OpenTelemetry.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use metrics::{
    Counter, CounterFn, Gauge, GaugeFn, Histogram, HistogramFn, Key, KeyName, Metadata, Recorder,
    SharedString, Unit,
};
use opentelemetry::KeyValue;
use opentelemetry::metrics::Meter;

/// A recorder that forwards every measurement to two recorders: `primary` (Prometheus) and OpenTelemetry.
pub(super) struct Fanout<P> {
    primary: P,
    otel: OtelRecorder,
    // `metrics::counter!` gọi `register_counter` mỗi lần chạy, nên giữ lại handle đã ghép: lần sau chỉ là một
    // lần tra bảng dưới khoá đọc rồi clone một `Arc`, không đăng ký lại hay cấp phát.
    counters: RwLock<HashMap<Key, Counter>>,
    gauges: RwLock<HashMap<Key, Gauge>>,
    histograms: RwLock<HashMap<Key, Histogram>>,
}

impl<P> Fanout<P> {
    pub(super) fn new(primary: P, meter: Meter, buckets: &[f64]) -> Self {
        Fanout {
            primary,
            otel: OtelRecorder::new(meter, buckets),
            counters: RwLock::default(),
            gauges: RwLock::default(),
            histograms: RwLock::default(),
        }
    }
}

impl<P: Recorder> Recorder for Fanout<P> {
    fn describe_counter(&self, key: KeyName, unit: Option<Unit>, description: SharedString) {
        self.otel.describe(&key, unit, description.clone());
        self.primary.describe_counter(key, unit, description);
    }

    fn describe_gauge(&self, key: KeyName, unit: Option<Unit>, description: SharedString) {
        self.otel.describe(&key, unit, description.clone());
        self.primary.describe_gauge(key, unit, description);
    }

    fn describe_histogram(&self, key: KeyName, unit: Option<Unit>, description: SharedString) {
        self.otel.describe(&key, unit, description.clone());
        self.primary.describe_histogram(key, unit, description);
    }

    fn register_counter(&self, key: &Key, metadata: &Metadata<'_>) -> Counter {
        cached(&self.counters, key, || {
            let both = Both(self.primary.register_counter(key, metadata), self.otel.counter(key));
            Counter::from_arc(Arc::new(both))
        })
    }

    fn register_gauge(&self, key: &Key, metadata: &Metadata<'_>) -> Gauge {
        cached(&self.gauges, key, || {
            let both = Both(self.primary.register_gauge(key, metadata), self.otel.gauge(key));
            Gauge::from_arc(Arc::new(both))
        })
    }

    fn register_histogram(&self, key: &Key, metadata: &Metadata<'_>) -> Histogram {
        cached(&self.histograms, key, || {
            let both =
                Both(self.primary.register_histogram(key, metadata), self.otel.histogram(key));
            Histogram::from_arc(Arc::new(both))
        })
    }
}

/// One handle of the primary recorder plus the matching OpenTelemetry handle.
struct Both<A, B>(A, Arc<B>);

impl<B: CounterFn> CounterFn for Both<Counter, B> {
    fn increment(&self, value: u64) {
        self.0.increment(value);
        self.1.increment(value);
    }

    fn absolute(&self, value: u64) {
        self.0.absolute(value);
        self.1.absolute(value);
    }
}

impl<B: GaugeFn> GaugeFn for Both<Gauge, B> {
    fn increment(&self, value: f64) {
        self.0.increment(value);
        self.1.increment(value);
    }

    fn decrement(&self, value: f64) {
        self.0.decrement(value);
        self.1.decrement(value);
    }

    fn set(&self, value: f64) {
        self.0.set(value);
        self.1.set(value);
    }
}

impl<B: HistogramFn> HistogramFn for Both<Histogram, B> {
    fn record(&self, value: f64) {
        self.0.record(value);
        self.1.record(value);
    }
}

/// Creates (once per name and label set) the OpenTelemetry instrument behind each `metrics` key.
struct OtelRecorder {
    meter: Meter,
    buckets: Vec<f64>,
    descriptions: RwLock<HashMap<String, (Option<Unit>, SharedString)>>,
}

impl OtelRecorder {
    fn new(meter: Meter, buckets: &[f64]) -> Self {
        OtelRecorder { meter, buckets: buckets.to_vec(), descriptions: RwLock::default() }
    }

    fn describe(&self, key: &KeyName, unit: Option<Unit>, description: SharedString) {
        // Khoá bị "nhiễm độc" (một thread panic khi đang giữ) vẫn dùng tiếp được: dữ liệu chỉ là bảng tra.
        self.descriptions
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.as_str().to_owned(), (unit, description));
    }

    /// Description and unit declared with `describe_*!` for `name`, if any.
    fn description(&self, name: &str) -> Option<(Option<Unit>, SharedString)> {
        self.descriptions.read().unwrap_or_else(PoisonError::into_inner).get(name).cloned()
    }

    fn counter(&self, key: &Key) -> Arc<OtelCounter> {
        Arc::new({
            let mut builder = self.meter.u64_counter(key.name().to_owned());
            if let Some((unit, description)) = self.description(key.name()) {
                builder = builder.with_description(description.into_owned());
                if let Some(unit) = unit {
                    builder = builder.with_unit(unit.as_canonical_label());
                }
            }
            OtelCounter {
                counter: builder.build(),
                attributes: attributes(key),
                last: AtomicU64::new(0),
            }
        })
    }

    fn gauge(&self, key: &Key) -> Arc<OtelGauge> {
        Arc::new({
            let mut builder = self.meter.f64_gauge(key.name().to_owned());
            if let Some((unit, description)) = self.description(key.name()) {
                builder = builder.with_description(description.into_owned());
                if let Some(unit) = unit {
                    builder = builder.with_unit(unit.as_canonical_label());
                }
            }
            OtelGauge {
                gauge: builder.build(),
                attributes: attributes(key),
                value: Mutex::new(0.0),
            }
        })
    }

    fn histogram(&self, key: &Key) -> Arc<OtelHistogram> {
        Arc::new({
            let mut builder = self
                .meter
                .f64_histogram(key.name().to_owned())
                .with_boundaries(self.buckets.clone());
            if let Some((unit, description)) = self.description(key.name()) {
                builder = builder.with_description(description.into_owned());
                if let Some(unit) = unit {
                    builder = builder.with_unit(unit.as_canonical_label());
                }
            }
            OtelHistogram { histogram: builder.build(), attributes: attributes(key) }
        })
    }
}

/// The handle stored for `key`, or a new one made by `create` (and stored).
fn cached<T: Clone>(map: &RwLock<HashMap<Key, T>>, key: &Key, create: impl FnOnce() -> T) -> T {
    if let Some(found) = map.read().unwrap_or_else(PoisonError::into_inner).get(key) {
        return found.clone();
    }
    let mut map = map.write().unwrap_or_else(PoisonError::into_inner);
    // Hai thread cùng thấy thiếu: thread vào sau lấy handle thread trước đã tạo.
    map.entry(key.clone()).or_insert_with(create).clone()
}

/// The key's labels as OpenTelemetry attributes.
fn attributes(key: &Key) -> Vec<KeyValue> {
    key.labels()
        .map(|label| KeyValue::new(label.key().to_owned(), label.value().to_owned()))
        .collect()
}

struct OtelCounter {
    counter: opentelemetry::metrics::Counter<u64>,
    attributes: Vec<KeyValue>,
    /// Highest value given to `absolute`, so the counter only adds the difference.
    last: AtomicU64,
}

impl CounterFn for OtelCounter {
    fn increment(&self, value: u64) {
        self.counter.add(value, &self.attributes);
    }

    fn absolute(&self, value: u64) {
        // Counter của OpenTelemetry chỉ cộng thêm: đổi "giá trị tuyệt đối" thành phần tăng so với lần trước.
        let previous = self.last.fetch_max(value, Ordering::Relaxed);
        if value > previous {
            self.counter.add(value - previous, &self.attributes);
        }
    }
}

struct OtelGauge {
    gauge: opentelemetry::metrics::Gauge<f64>,
    attributes: Vec<KeyValue>,
    /// Current value: OpenTelemetry gauges only take a whole value, so `increment` and `decrement` are applied
    /// here first.
    value: Mutex<f64>,
}

impl OtelGauge {
    fn update(&self, change: impl Fn(f64) -> f64) {
        // Tính và ghi dưới cùng một khoá: hai thread cập nhật cùng lúc không thể ghi giá trị cũ đè giá trị mới.
        let mut value = self.value.lock().unwrap_or_else(PoisonError::into_inner);
        *value = change(*value);
        self.gauge.record(*value, &self.attributes);
    }
}

impl GaugeFn for OtelGauge {
    fn increment(&self, value: f64) {
        self.update(|current| current + value);
    }

    fn decrement(&self, value: f64) {
        self.update(|current| current - value);
    }

    fn set(&self, value: f64) {
        self.update(|_| value);
    }
}

struct OtelHistogram {
    histogram: opentelemetry::metrics::Histogram<f64>,
    attributes: Vec<KeyValue>,
}

impl HistogramFn for OtelHistogram {
    fn record(&self, value: f64) {
        self.histogram.record(value, &self.attributes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use metrics_exporter_prometheus::PrometheusBuilder;
    use opentelemetry::metrics::MeterProvider as _;
    use opentelemetry_sdk::error::OTelSdkResult;
    use opentelemetry_sdk::metrics::data::{
        AggregatedMetrics, Metric, MetricData, ResourceMetrics,
    };
    use opentelemetry_sdk::metrics::exporter::PushMetricExporter;
    use opentelemetry_sdk::metrics::{PeriodicReader, SdkMeterProvider, Temporality};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// Bộ xuất giữ giá trị cuối của từng số đo. Tự viết vì bộ có sẵn của `opentelemetry_sdk` nằm sau feature `testing`:
    /// bật nó thì bản test và binary phát hành phải dựng riêng cả nhóm thư viện OpenTelemetry.
    #[derive(Clone, Default)]
    struct LastValues(Arc<Mutex<HashMap<String, f64>>>);

    impl PushMetricExporter for LastValues {
        async fn export(&self, metrics: &ResourceMetrics) -> OTelSdkResult {
            let mut values = self.0.lock().unwrap();
            for metric in metrics.scope_metrics().flat_map(|scope| scope.metrics()) {
                values.insert(metric.name().to_owned(), number(metric));
            }
            Ok(())
        }

        fn force_flush(&self) -> OTelSdkResult {
            Ok(())
        }

        fn shutdown_with_timeout(&self, _: Duration) -> OTelSdkResult {
            Ok(())
        }

        fn temporality(&self) -> Temporality {
            Temporality::Cumulative
        }
    }

    /// Giá trị cuối của số đo `name` mà bộ xuất đã nhận.
    fn value(exporter: &LastValues, name: &str) -> f64 {
        let values = exporter.0.lock().unwrap();
        *values.get(name).unwrap_or_else(|| panic!("{name} was not exported"))
    }

    /// Tổng, gauge, hay số lần của histogram.
    fn number(metric: &Metric) -> f64 {
        match metric.data() {
            AggregatedMetrics::U64(MetricData::Sum(sum)) => {
                sum.data_points().map(|point| point.value() as f64).sum()
            }
            AggregatedMetrics::F64(MetricData::Gauge(gauge)) => {
                gauge.data_points().map(|point| point.value()).sum()
            }
            AggregatedMetrics::F64(MetricData::Histogram(histogram)) => {
                histogram.data_points().map(|point| point.count() as f64).sum()
            }
            other => panic!("{}: unexpected data {other:?}", metric.name()),
        }
    }

    #[test]
    fn so_do_di_toi_ca_prometheus_va_opentelemetry() {
        let exporter = LastValues::default();
        let provider = SdkMeterProvider::builder()
            .with_reader(PeriodicReader::builder(exporter.clone()).build())
            .build();
        let prometheus = PrometheusBuilder::new().build_recorder();
        let handle = prometheus.handle();
        let fanout = Fanout::new(prometheus, provider.meter("test"), &[0.1, 1.0]);

        metrics::with_local_recorder(&fanout, || {
            metrics::describe_counter!("notes_created_total", "Notes created.");
            metrics::counter!("notes_created_total", "channel" => "web").increment(2);
            metrics::counter!("notes_created_total", "channel" => "web").increment(3);
            // `absolute` chỉ cộng phần tăng: 10 rồi 12 là thêm 12 so với 0, không phải 22.
            metrics::counter!("rows_seen_total").absolute(10);
            metrics::counter!("rows_seen_total").absolute(12);
            metrics::counter!("rows_seen_total").absolute(4);
            metrics::gauge!("queue_depth").set(5.0);
            metrics::gauge!("queue_depth").increment(2.0);
            metrics::gauge!("queue_depth").decrement(4.0);
            metrics::histogram!("job_duration_seconds").record(0.2);
            metrics::histogram!("job_duration_seconds").record(3.0);
        });
        provider.force_flush().unwrap();

        assert_eq!(value(&exporter, "notes_created_total"), 5.0);
        assert_eq!(value(&exporter, "rows_seen_total"), 12.0);
        assert_eq!(value(&exporter, "queue_depth"), 3.0);
        assert_eq!(value(&exporter, "job_duration_seconds"), 2.0);
        // Prometheus vẫn nhận đủ như trước.
        let text = handle.render();
        assert!(text.contains(r#"notes_created_total{channel="web"} 5"#), "{text}");
        assert!(text.contains("queue_depth 3"), "{text}");
    }
}
