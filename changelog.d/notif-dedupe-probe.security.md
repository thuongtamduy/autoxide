- Module `notifications`: the `dedupe_key` of a sent notification is now unique per kind **and recipient**
  (migration `m0006_dedupe_per_recipient`, column `notifications_messages.recipient_key`). Before, a caller
  with `notifications.send` could tell who the tenant admins are, or who already got a key, by reusing a
  key for another recipient (`tenant_admins` with key `K`, then `user_id = X` with key `K:X`, returned the
  old message only when X was an admin). Retrying the same request with the same key still sends nothing new;
  the same key to another recipient is now a new notification. REST, MCP and manual email alike.
