- Module `notifications`: every inbox notification says why you received it (`reason`: `security`,
  `activity`, `assigned`, `mentioned`, `subscribed`, `role`, `manual`; modules set it with
  `Notification::reason`). `PATCH /me/inbox/{id}` marks a notification done (deleted 90 days later) or saved
  (kept); `GET /me/inbox` filters by `state`, `unread`, `kind`, `category` and `reason`, and these filters
  can be saved as kernel saved views. Matching MCP tool: `update_inbox_item`.
