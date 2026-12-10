- Module `webhooks`: `POST /api/v1/webhooks/{id}/secret` takes `keep_previous_hours` (up to 72): the old secret keeps
  signing next to the new one until then (two signatures in `webhook-signature`, as Standard Webhooks allows), so
  receivers switch secrets without losing a delivery. Without it the old secret stops at once, as before.
- Module `webhooks`: an endpoint where no delivery succeeds for 5 days after one failed for good is turned off by the server
  (`paused_reason: delivery_failing`, event `webhooks.endpoint_paused`); `POST /api/v1/webhooks/{id}/recover` then
  queues again the failed deliveries since a given time (event `webhooks.deliveries_recovered`).
- Module `webhooks`: `GET /api/v1/webhooks/deliveries/{id}` shows a delivery with the exact body sent and the first
  2048 bytes of the endpoint's answer; `POST /api/v1/webhooks/{id}/test` sends a `webhooks.test` event to one
  endpoint.
- Module `webhooks`: MCP tools `webhooks.list_endpoints`, `webhooks.get_delivery`, `webhooks.send_test` and
  `webhooks.recover_deliveries`. Guide: `docs/guides/webhooks.md`.
