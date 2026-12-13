- Module `webhooks`: the body of a delivery (the event payload, which may hold personal data) and the start of the
  receiver's answer are removed `AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS` days (default 7, 1 to 30) after the delivery
  ended, instead of being kept the full 30 days; status, HTTP status and times stay. Such a delivery shows
  `payload: null` and can no longer be sent again (`409 webhooks.delivery_body_removed`).
