- Module `notifications`: `POST /api/v1/notifications/messages/group` and the MCP tool `send_group_notification` no
  longer return `recipients`; the answer is only `queued`. The group counts grants inherited from units above, so the
  number told a sender holding `notifications.send_group` only at a lower unit how many people hold a permission
  outside their scope (e.g. the tenant's admins). `notifications.group_too_large` no longer gives the group's size, only
  the limit. With `notifications.messages.read`, find the messages in the send log by `kind`.
