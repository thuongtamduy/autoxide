- Module `notifications`: send a notification to everyone who holds a permission at an organization unit ("everyone
  who approves orders at branch A"): `POST /api/v1/notifications/messages/group`, MCP tool
  `send_group_notification`, and `Recipient::Holders(HolderGroup)` for other modules. Needs `notifications.send` and
  the new unit-scoped permission `notifications.send_group` at that unit (at the tenant's root to include the units
  below). The people are looked up in a background job page by page; each goes through their own preferences, quiet
  hours and consent, never gets the same send twice, and is never listed back (only the count). A `dedupe_key` may no
  longer start with `~` (kept for keys the server makes). At most
  `AUTOXIDE_NOTIFICATIONS_GROUP_MAX_RECIPIENTS` people (default 1000) per send (`notifications.group_too_large`); without
  a module that lists permission holders (`auth`) the send is refused (`notifications.group_unavailable`).
