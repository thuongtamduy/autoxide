- Module `webhooks`: an `http://` endpoint saved while `AUTOXIDE_WEBHOOKS_ALLOW_HTTP` was on is no longer sent to
  once the setting is off. The delivery fails at once (not retried) and the server turns the endpoint off with
  `paused_reason: "insecure_url"` (event `webhooks.endpoint_paused`); turning it on again needs an `https://` URL.
- Module `webhooks`: the reconciliation of the `webhooks.endpoints` plan limit counts endpoints on the latest
  data, not on a lagging read replica, so a tenant can no longer end up with more endpoints than its plan allows.
