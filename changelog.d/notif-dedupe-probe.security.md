- Module `notifications`: the `dedupe_key` of a sent notification is now unique per kind **and recipient**
  (migration `m0006_dedupe_per_recipient`, column `notifications_messages.recipient_key`). Before, a caller
  with `notifications.send` could tell who the tenant admins are, or who already got a key, by reusing a
  key for another recipient (`tenant_admins` with key `K`, then `user_id = X` with key `K:X`, returned the
  old message only when X was an admin). Retrying the same request with the same key still sends nothing new;
  the same key to another recipient is now a new notification. REST, MCP and manual email alike. Raw
  addresses are kept only as a SHA-256 hash in `recipient_key`, replaced by the retention purge like `address`.
- Module `notifications`: `POST /messages/{id}/retry` and the MCP tool `notifications.retry_message` now also need
  `notifications.messages.read`, since the answer is the send log row (recipient and address); with only
  `notifications.send`, retrying the messages of a `tenant_admins` send revealed the admins' email addresses.
- Module `notifications`: the hourly per-recipient limit counts `tenant_admins` and group sends apart from direct
  sends, so a `throttled` skip no longer tells whether a user is an admin or in a group.
