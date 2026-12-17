- Module `webhooks`: a receiver answering `429` or `503` with `Retry-After` (seconds or an HTTP date, at most one hour)
  holds every delivery to that endpoint until then; a `410 Gone` turns the endpoint off at once (`paused_reason`
  `endpoint_gone`, event `webhooks.endpoint_paused`) instead of retrying for a day and a half.
- Module `webhooks`: an endpoint can subscribe to `<module>.*` (for example `auth.*`): every event of that module,
  including events added later, with the same permission checks as naming each event.
- Module `webhooks`: the MCP tool `webhooks.list_deliveries` is now paired with `GET /api/v1/webhooks/deliveries` (and
  `GET /api/v1/webhooks/{id}/deliveries` through `endpoint_id`).
