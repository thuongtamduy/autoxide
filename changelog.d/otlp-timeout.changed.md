- OTLP export: each send times out after 10 seconds and redirects are not followed; `OTEL_EXPORTER_OTLP_TIMEOUT`
  and the per-signal timeout variables no longer have an effect. `OTEL_EXPORTER_OTLP_ENDPOINT` is checked more
  strictly at start: an address with a user, query, fragment or a `/v1/<signal>` path is refused with a message that
  says what to fix.
