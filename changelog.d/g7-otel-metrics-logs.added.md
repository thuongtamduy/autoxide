- OpenTelemetry: metrics and logs can also be exported over OTLP/HTTP to the collector in
  `OTEL_EXPORTER_OTLP_ENDPOINT`, with `AUTOXIDE_OTEL_METRICS=true` and `AUTOXIDE_OTEL_LOGS=true` (both off by
  default; `OTEL_METRIC_EXPORT_INTERVAL` sets the metric period). Prometheus `/metrics` and logs on stderr are
  unchanged; exported logs carry the trace and span id.
