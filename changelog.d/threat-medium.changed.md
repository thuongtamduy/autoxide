- Events of `webhooks` carry `org_id` (`null` for an endpoint of the whole tenant) and are declared `about_unit`;
  new event `webhooks.endpoint_paused`. Webhook endpoints carry `org_id` and `paused_reason`.
- Setting `AUTOXIDE_EVENTS_WS_RECHECK_SECONDS` is renamed `AUTOXIDE_EVENTS_RECHECK_SECONDS` (default 10 instead of
  60) and applies to SSE as well as WebSocket.
- A `Throttle` window is at most one day.
- Kernel: `Authenticator::credential_active` tells whether an API key or OAuth grant was revoked, for modules that
  act later with the rights of whoever set them up (default `true`).
