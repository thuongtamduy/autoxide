- Module `webhooks`: an endpoint belongs to a unit. `webhooks.manage` is now scoped: a person who manages webhooks
  for one branch creates endpoints of that branch only (`org_id`), and such an endpoint receives only events that
  name a unit in that branch, only while its owner (whoever created, changed or turned it on last) still holds
  `webhooks.manage` and the event's `stream_permission` there. When the owner loses their account or the permission,
  or the API key / app approval they used is revoked, the server turns the endpoint off (`paused_reason`, event
  `webhooks.endpoint_paused`). Branch managers see only their branch's endpoints and deliveries. Endpoints of the
  whole tenant behave as before, but creating or changing one now needs each event's `stream_permission` for the
  whole tenant.
- Automations: a rule saved with an API key or an MCP client approval stops (`credential_revoked`) as soon as that
  credential is revoked, checked at every run — no longer only when the revocation event is delivered. Revocation
  events of API keys and OAuth grants are retried until every module handled them.
- Event streams (SSE and WebSocket) check the caller's credentials and permissions again every
  `AUTOXIDE_EVENTS_RECHECK_SECONDS` (10 s): a revoked token or locked account closes the stream, a removed role,
  permission or membership condition stops the events no longer allowed — within seconds instead of up to 30 minutes.
- `POST /api/v1/kernel/sync/batch`: each write counts as one request against the rate limits per address, per API
  key and per tenant (like each GraphQL field); a write over a limit answers `429` in its result and is not run.
- Limiter tables (`<module>_throttle`) store keys (IP addresses, phone numbers, emails) as an HMAC under the server's
  key instead of a plain SHA-256, and the kernel purges every limiter table of every module each hour (rows older
  than 25 hours). Counters in progress restart from zero once after the upgrade.
- `AUTOXIDE_SECRET_KEY` is required in production: the server refuses to start without it when
  `AUTOXIDE_HTTP_PUBLIC_URL` starts with `https://` (as with `AUTOXIDE_TENANCY_MODE=multi`); the error says how to
  make one. A development server (no public URL, or an `http://` one) still runs without it.
- Webhook endpoints of the whole tenant: changing the address or the events, or turning one on again, needs the
  `stream_permission` of every event it receives (as creating it does), and an endpoint created, pointed or turned
  on with an API key or an MCP client approval is turned off (`credential_revoked`) once that credential is revoked.
- An event stream whose periodic check fails because of server or database trouble (`500`, `503`) stays open with
  what it was allowed and is checked again next time, at most twice in a row; `401`, `403` and `429` close it.
