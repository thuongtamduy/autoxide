- Module `webhooks`: extra headers per endpoint (`headers` on create / `PATCH`, at most 10, e.g. the receiver's
  token); headers the server sets itself cannot be replaced, values are stored encrypted and only `header_names`
  is ever shown.
- Module `webhooks`: the history of every attempt to send a delivery (time, HTTP status, `duration_ms`, short
  error) at `GET /api/v1/webhooks/deliveries/{id}/attempts` and the tool `webhooks.list_attempts`, kept
  `AUTOXIDE_WEBHOOKS_KEEP_ATTEMPTS_DAYS` days (30 by default).
- Module `webhooks`: `GET /api/v1/webhooks/events/{name}/example` and the tool `webhooks.get_event_example` return
  an example body for any event, built from its payload schema.
- Module `webhooks`: tenant setting `webhooks.pause_after_days` (1 to 90, default 5) for when an endpoint whose
  deliveries keep failing is turned off.
