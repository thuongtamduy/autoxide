- Module `webhooks`: `POST /api/v1/webhooks/{id}/test` is recorded in the audit log (event `webhooks.test_sent`) and
  limited to 10 per minute per endpoint; `POST /api/v1/webhooks/{id}/recover` to 60 calls per hour per endpoint.
  Over the limit: `429 webhooks.rate_limited` with `Retry-After`.
