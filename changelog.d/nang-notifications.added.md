- Module `notifications`: quiet hours and email digest per person (`GET` / `PUT
  /api/v1/notifications/me/delivery-settings`, MCP `notifications.get_my_delivery_settings`,
  `notifications.set_my_delivery_settings`). During quiet hours transactional SMS and push wait until they
  end; with a digest (`hourly`, `daily`) transactional emails are sent as one summary email of kind
  `notifications.digest`. Security notifications are never held.
- Module `notifications`: `POST /api/v1/notifications/messages/{id}/retry` (MCP `notifications.retry_message`,
  permission `notifications.send`) sends a `failed` message again.
- Module `notifications`: `PATCH /api/v1/notifications/me/inbox/{id}` takes `read` to mark a notification
  read or unread again.
