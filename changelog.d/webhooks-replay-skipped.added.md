- Module `webhooks`: events an endpoint would have received while turned off (by a person or by the server) are kept
  as deliveries with status `skipped`, not sent, during the first `AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS` days it is
  off. `POST /api/v1/webhooks/{id}/replay-skipped` (MCP tool
  `replay_skipped`) queues them again once the endpoint is on: 100 per call, each one once even when called again or
  at the same time, needs a recent sign-in, an AI agent needs a person's approval, and it shares the hourly limit of
  `recover`. The delivery list filters on `status=skipped`.
