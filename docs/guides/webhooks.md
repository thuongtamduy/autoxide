# Sending events to other systems with webhooks

Vietnamese: [`webhooks.vi.md`](webhooks.vi.md). Examples use `curl` with `API` set to your server (`export API=https://api.example.com`). They run as tests against every build, so they match the server of this version.

A webhook endpoint is an `https://` address of another system that receives the events it subscribes to, as signed `POST` requests following [Standard Webhooks](https://www.standardwebhooks.com). Managing endpoints needs the `webhooks.manage` permission; creating one, pointing it elsewhere and replacing its secret also need a recent sign-in.

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# save: TOKEN=.data.access_token
```

## 1. Pick events and create an endpoint

`GET /api/v1/webhooks/events` lists every event with its description and the JSON Schema of its payload. Subscribe to names, or to `*` for every event.

<!-- example: event-types -->
```bash
curl -sS "$API/api/v1/webhooks/events?limit=5" -H "Authorization: Bearer $TOKEN"
```

<!-- example: create-endpoint -->
```bash
curl -sS "$API/api/v1/webhooks" -H "Authorization: Bearer $TOKEN" \
  --json '{"url":"https://example.com/hooks/autoxide","description":"CRM sync","events":["auth.user_created"]}'
# expect: 201
# save: ENDPOINT=.data.id
```

The answer carries `secret` (`whsec_…`) **once**: store it with the receiver. Addresses in private or local networks are refused unless the server sets `AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS=true`.

When the receiver also wants a header of its own (a token, an API key), give it in `headers`, e.g. `"headers":{"Authorization":"Bearer …"}`: at most 10, sent with every request. Headers the server sets itself (`webhook-*`, `content-type`, `user-agent`, `traceparent`, `autoxide-*`…) cannot be replaced. Values are stored encrypted and never shown again: answers and events only list `header_names`. `PATCH` with `headers` replaces them all (`{}` removes them).

To build a receiver before any real event happens, `GET /api/v1/webhooks/events/{name}/example` returns a body exactly as an endpoint receives it for that event, every payload field filled from the event's schema.

<!-- example: event-example -->
```bash
curl -sS "$API/api/v1/webhooks/events/webhooks.endpoint_created/example" -H "Authorization: Bearer $TOKEN"
```

## 2. Verify each request

Each request has the headers `webhook-id`, `webhook-timestamp` and `webhook-signature`. Check them with a Standard Webhooks library and the secret, before trusting the body; reject timestamps older than a few minutes. The same event may arrive twice (a retry): `webhook-id` stays the same, process it once. Answer any `2xx` within 10 seconds (`AUTOXIDE_WEBHOOKS_TIMEOUT_SECONDS`); do the slow work afterwards.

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

## 3. Send a test event

`POST /api/v1/webhooks/{id}/test` sends an event of type `webhooks.test` to this endpoint only, signed and retried like any other; its payload carries no data. Follow the delivery it returns. Each test is recorded in the audit log (`webhooks.test_sent`); at most 10 per minute for the endpoints sending to one address (`scheme://host:port`), then `429 webhooks.rate_limited` with `Retry-After`.

<!-- example: send-test -->
```bash
curl -sS -X POST "$API/api/v1/webhooks/$ENDPOINT/test" -H "Authorization: Bearer $TOKEN"
# expect: 202
# save: DELIVERY=.data.id
```

## 4. See what was sent and what the receiver answered

`GET /api/v1/webhooks/deliveries/{id}` shows a delivery with the exact body sent (`payload`), its status, the HTTP status of the last answer and the first 2048 bytes of the answer's body (`response_body`). `GET /api/v1/webhooks/deliveries/{id}/attempts` lists every attempt to send it: when, the HTTP status, how long it took (`duration_ms`) and why it failed. `GET /api/v1/webhooks/deliveries?status=failed` lists the failed ones of every endpoint you manage. Deliveries are kept 30 days; attempts `AUTOXIDE_WEBHOOKS_KEEP_ATTEMPTS_DAYS` days (30 by default, never longer than their delivery).

<!-- example: get-delivery -->
```bash
curl -sS "$API/api/v1/webhooks/deliveries/$DELIVERY" -H "Authorization: Bearer $TOKEN"
```

<!-- example: delivery-attempts -->
```bash
curl -sS "$API/api/v1/webhooks/deliveries/$DELIVERY/attempts" -H "Authorization: Bearer $TOKEN"
```

<!-- example: failed-deliveries -->
```bash
curl -sS "$API/api/v1/webhooks/deliveries?status=failed" -H "Authorization: Bearer $TOKEN"
```

## 5. Retries, pausing and sending again

A delivery that does not get a `2xx` is retried with growing delays, 13 attempts over about two hours, then it is `failed`. When no delivery to an endpoint has succeeded for **5 days** after one failed for good (a tenant changes it with the setting `webhooks.pause_after_days`, 1 to 90), the next one that fails for good turns the endpoint off: `paused_reason` is `delivery_failing` and the event `webhooks.endpoint_paused` is recorded. Once the receiver works again, turn the endpoint on (`PATCH` with `"disabled": false`) and send what it missed with `POST /api/v1/webhooks/{id}/recover`: it queues again the failed deliveries created since `since`, 100 per call (`more: true` means call again), at most 60 calls per hour for the endpoints sending to one address. One delivery is sent again with `POST /api/v1/webhooks/deliveries/{id}/redeliver`, at most 60 times per minute per address. Both keep the original body and `webhook-id`.

<!-- example: recover -->
```bash
curl -sS "$API/api/v1/webhooks/$ENDPOINT/recover" -H "Authorization: Bearer $TOKEN" \
  --json '{"since":"2026-12-01T00:00:00Z"}'
# expect: 202
```

## 6. Replace the secret without losing deliveries

`POST /api/v1/webhooks/{id}/secret` returns a new secret, once. With `keep_previous_hours` (up to 72), the old secret keeps signing too until then: `webhook-signature` carries two signatures separated by a space, new first, and Standard Webhooks libraries accept the request when either matches. Switch the receiver to the new secret at any time in that window. Without a body (or with `0`) the old secret stops at once: do that when the secret leaked.

<!-- example: rotate-secret -->
```bash
curl -sS "$API/api/v1/webhooks/$ENDPOINT/secret" -H "Authorization: Bearer $TOKEN" \
  --json '{"keep_previous_hours":24}'
```

## AI agents

The MCP tools `webhooks.list_endpoints`, `webhooks.list_deliveries`, `webhooks.get_delivery`, `webhooks.list_attempts`, `webhooks.get_event_example`, `webhooks.send_test`, `webhooks.recover_deliveries` and `webhooks.redeliver` call the same service with the same permission. Creating endpoints and replacing secrets stay REST-only, behind a recent sign-in.
