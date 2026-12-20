- `OTEL_EXPORTER_OTLP_ENDPOINT` accepts an `https://` collector address; its certificate is checked against the
  operating system's trust store. The exporters no longer follow redirects, so the OTLP headers reach only the
  configured collector.
