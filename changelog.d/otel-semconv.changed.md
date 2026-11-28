- Tracing: spans follow the OpenTelemetry semantic conventions — requests named `<METHOD> <route>` with
  `http.request.method` and `error.type` on 5xx, jobs and event deliveries `process <kind>` with `messaging.*`,
  provider calls as client spans with `server.address`; the resource carries `service.version`. Outgoing calls
  (providers, AI, S3, OIDC / OAuth metadata, webhooks) carry `traceparent`. New kernel API
  `telemetry::propagate` / `telemetry::inject`.
