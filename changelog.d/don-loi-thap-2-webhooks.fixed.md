- Webhooks: the hand-sent calls are limited per address (`scheme://host:port`) instead of per endpoint, so many
  endpoints pointing at one address no longer multiply the requests sent there: tests 10 per minute, bulk
  resends 60 per hour, and resending one delivery (newly limited) 60 per minute (429 `webhooks.rate_limited`).
- Webhooks: `webhooks.endpoint_updated` carries `headers_replaced: true` in `after` when the change replaced the
  extra headers, so a change of header values alone (never shown) no longer looks like no change.
