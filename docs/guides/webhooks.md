# Webhooks: sending events to other systems

Read when: pushing events to another system's `https://` endpoint, building the receiver, or debugging deliveries.

## Rules

- Requests are signed `POST`s following [Standard Webhooks](https://www.standardwebhooks.com). Permission
  `webhooks.manage`; creating, re-pointing, turning on, replacing the secret and replaying skipped deliveries also
  need a recent sign-in (REST and MCP).
- **Events:** `GET /api/v1/webhooks/events` lists names with payload JSON Schema; subscribe to names or `*`.
  `GET /api/v1/webhooks/events/{name}/example` returns a body exactly as a receiver gets it.
- **Create:** `POST /api/v1/webhooks` answers the `secret` (`whsec_…`) **once**. Only `https://` URLs to public
  addresses are accepted. For a local trial, set both `AUTOXIDE_WEBHOOKS_ALLOW_HTTP=true` (accepts `http://`) and
  `AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS=true` (accepts loopback / private addresses such as
  `http://127.0.0.1:9000/hook`); keep both off in production. Turning `AUTOXIDE_WEBHOOKS_ALLOW_HTTP` off later also
  stops sending to `http://` endpoints saved before: the next delivery to one fails at once (no retries) and the
  server turns the endpoint off (`paused_reason: insecure_url`, event `webhooks.endpoint_paused`; the delivery's
  `last_error` starts with `insecure_url:`). Turn it on with an `https://` `url` (custom `headers` are dropped when the
  address moves: send them again), then resend with `recover` (failed) and `replay-skipped` (events while it was off). Optional `headers` (≤ 10, stored encrypted, only
  `header_names` shown; `PATCH` replaces them all, `{}` removes); server headers (`webhook-*`, `content-type`,
  `user-agent`, `traceparent`, `autoxide-*`…) cannot be overridden.
- **Endpoint cap:** a plan can set the limit `webhooks.endpoints` (see [plans.md](plans.md); 50 is a sensible level) for
  the number of endpoints a tenant keeps at all its units. Paused and turned-off (`disabled`) endpoints **count**; only
  deleting one frees its slot. At the cap `POST /api/v1/webhooks` (and the MCP create tool) answers
  `403 webhooks.endpoint_limit_exceeded` (`used`, `max`). No plan, or a plan without that key, means no cap.
- **Receiver:** verify `webhook-id`, `webhook-timestamp`, `webhook-signature` with a Standard Webhooks library before
  trusting the body; reject old timestamps; dedupe on `webhook-id` (retries keep it); answer `2xx` within
  `AUTOXIDE_WEBHOOKS_TIMEOUT_SECONDS`, do slow work afterwards.
- **Test:** `POST /api/v1/webhooks/{id}/test` sends `webhooks.test` (no data) to that endpoint only, audited
  (`webhooks.test_sent`); 10/minute per target address (`scheme://host:port`), then `429 webhooks.rate_limited`.
- **History:** `GET /api/v1/webhooks/deliveries[?status=failed]` (`from` / `to` by creation time), `…/deliveries/{id}`
  (exact `payload`, last status, first 2048 bytes of `response_body`), `…/deliveries/{id}/attempts` (`duration_ms`,
  error). Deliveries kept 30 days; attempts `AUTOXIDE_WEBHOOKS_KEEP_ATTEMPTS_DAYS` (never longer than their delivery).
  The body (`payload`, may hold personal data) and `response_body` are removed `AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS`
  (default 7, 1–30) days after the delivery ended (succeeded, failed or skipped); status, HTTP status and
  times stay. A delivery without its body cannot be sent again (`409 webhooks.delivery_body_removed`).
- **Personal data:** an event that lists a `personal_permission` in `GET /api/v1/kernel/modules` carries personal data.
  Without that permission at the event's unit, `…/deliveries/{id}` (REST, MCP `webhooks.get_delivery`, GraphQL) answers
  `payload` and `response_body` as `null`, and `withheld` says why: `personal_data` with the `permission`, or
  `event_not_declared` when the event's module is turned off (nobody sees that payload). Status, times, HTTP status and
  event name stay. Subscribing to such an event (by name, `<module>.*` or `*`), changing the `url` or `events` of an
  endpoint that receives it, or turning that endpoint on needs the permission too (`403 permission_denied`), so nobody
  points it at a server of their own to read it; endpoints already running keep working while their owner holds it.
- **Retries:** up to 50 attempts over about a day and a half (waits double from 2 s up to 1 h, with jitter), then `failed`. If nothing succeeded for 5 days (tenant setting
  `webhooks.pause_after_days`, 1–90) after a final failure, the next final failure pauses the endpoint
  (`paused_reason: delivery_failing`, event `webhooks.endpoint_paused`). A URL that points to a private or loopback
  address, or whose host resolves only to such addresses (checked at every connection, since DNS can change after
  creation), fails at once without retries, with that reason in `last_error`; it counts as a final failure for the
  pause rule above. Once the URL or its DNS is fixed, resend with `redeliver` or `recover` (below).
- **Paused by the upgrade from 0.9** (`paused_reason: creator_outside_tenant`): see
  [Upgrading from 0.9](../RUNBOOK.md#upgrading-from-09).
- **Early warning:** 10 failed attempts in a row, or a final failure when the endpoint was working, record
  `webhooks.endpoint_failing` (once until a delivery succeeds); `notifications` tells the people who hold
  `webhooks.manage` at the endpoint's unit, and again when the endpoint is paused.
- **Concurrent changes:** `GET` and the write answers carry an `ETag` (also `version` in the body). Send it as `If-Match`
  on `PATCH` and `DELETE` (`version` in the MCP tools): an endpoint changed since answers `412`, nothing is changed. An AI
  agent whose `DELETE` waits for a person's approval must send it (`428` without).
- **Per-endpoint load:** at most `AUTOXIDE_WEBHOOKS_ENDPOINT_CONCURRENCY` (default 2) deliveries to one endpoint are in
  flight at once; the others wait in the queue without using an attempt. After 3 failed attempts in a row (any
  deliveries), the endpoint backs off (5 s, doubling, at most 5 min): its other deliveries wait, and those sent after
  the wait probe it; a success ends the backoff. A delivery still waiting when its retry window is over (the ~1.5 days of
  50 attempts plus 15 minutes, counted from creation, redelivery or recovery) fails without being sent (`last_error`
  says so). Deliveries are not ordered: use the event `timestamp`.
- **Resend:** after fixing the receiver, `PATCH` `"disabled": false`, then `POST /api/v1/webhooks/{id}/recover` with
  `since` (100 per call, `more: true` = call again; 60 calls/hour per address). One delivery:
  `POST …/deliveries/{id}/redeliver` (60/minute per address). Both keep the body and `webhook-id`.
- **Changed endpoint:** a delivery is sent only if the endpoint, as it is when sending, still takes it. After the
  endpoint changed (new owner, events, URL, turned on), every delivery recorded before the change (pending retries,
  resent, recovered or replayed ones) is checked again against its current `events` and its current owner's access to
  the event (a unit's endpoint: the event's unit). One that no longer qualifies, or whose event no running module
  declares, ends `failed` without a request
  (`last_error` says so).
- **Turned off / paused:** events an endpoint would have received while turned off (by a person or by the server) are
  kept as `skipped` deliveries, not sent, during the first `AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS` days it is off;
  after that nothing is recorded. After turning it on, `POST /api/v1/webhooks/{id}/replay-skipped` queues those
  whose body is still kept, oldest first (100 per call, `more: true` = call again; shares the 60 calls/hour of
  `recover`). Each is queued once, even when called again or at the same time; it needs a recent sign-in, and an AI
  agent needs a person's approval. Audited as `webhooks.deliveries_recovered` with `status: skipped`.
- **Secret rotation:** `POST /api/v1/webhooks/{id}/secret` returns a new secret once. `keep_previous_hours` (≤ 72)
  keeps signing with the old one too (two signatures, new first); without it the old one stops at once — use that
  for a leak.

## Example

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# expect: 202
# save: MFA_TOKEN=.data.mfa_token
```

<!-- example: sign-in-code -->
```bash
curl -sS "$API/api/v1/auth/login/mfa" \
  --json '{"mfa_token":"'"$MFA_TOKEN"'","code":"'"$(oathtool --totp -b "$TOTP_SECRET")"'"}'
# save: TOKEN=.data.access_token
```

<!-- example: event-types -->
```bash
curl -sS "$API/api/v1/webhooks/events?limit=5" -H "Authorization: Bearer $TOKEN"
```

<!-- example: create-endpoint -->
```bash
curl -sS "$API/api/v1/webhooks" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"url":"https://example.com/hooks/autoxide","description":"CRM sync","events":["auth.user_created"]}'
# expect: 201
# save: ENDPOINT=.data.id
```

<!-- example: send-test -->
```bash
curl -sS -X POST "$API/api/v1/webhooks/$ENDPOINT/test" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)"
# expect: 202
# save: DELIVERY=.data.id
```

<!-- example: delivery-attempts -->
```bash
curl -sS "$API/api/v1/webhooks/deliveries/$DELIVERY/attempts" -H "Authorization: Bearer $TOKEN"
```

<!-- example: recover -->
```bash
curl -sS "$API/api/v1/webhooks/$ENDPOINT/recover" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"since":"2026-12-01T00:00:00Z"}'
# expect: 202
```

<!-- example: rotate-secret -->
```bash
curl -sS "$API/api/v1/webhooks/$ENDPOINT/secret" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"keep_previous_hours":24}'
```

Receiver (Node, `standardwebhooks`):

```js
import { Webhook } from "standardwebhooks";

const wh = new Webhook(process.env.AUTOXIDE_WEBHOOK_SECRET);
// Throws when no signature matches or the timestamp is too old.
const event = wh.verify(rawBody, {
  "webhook-id": req.headers["webhook-id"],
  "webhook-timestamp": req.headers["webhook-timestamp"],
  "webhook-signature": req.headers["webhook-signature"],
});
```
