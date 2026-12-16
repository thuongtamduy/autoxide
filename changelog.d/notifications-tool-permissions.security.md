- Module `notifications`: the MCP tool `send_group_notification` now declares both `notifications.send_group` and
  `notifications.send`, like the REST endpoint; before, it declared only `notifications.send_group`, so it was listed
  for a caller without `notifications.send` (the call itself was still refused). `retry_message` is no longer listed
  for a caller without `notifications.messages.read`.
