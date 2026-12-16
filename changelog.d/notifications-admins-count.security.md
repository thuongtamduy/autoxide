- Module `notifications`: a manual send to `tenant_admins` (`POST /api/v1/notifications/messages`, MCP tool
  `send_notification`) now always answers an empty `message_ids` and `skipped`. Before, their number told a caller
  with only `notifications.send` how many admins the tenant has. With `notifications.messages.read`, find the
  messages in the send log by `kind` (their `dedupe_key` is `~admins:<key>`).
