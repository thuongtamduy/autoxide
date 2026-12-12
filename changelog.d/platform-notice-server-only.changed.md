- Module `notifications`: a kind can be server-only (`NotificationKind::server_only()`; every `security` kind and
  every kind of `notifications`, including `notifications.platform_notice`). `POST /messages`,
  `POST /messages/email` and the MCP send tools refuse it (422, `automatic` on `kind`), and
  `POST /messages/{id}/retry` refuses a message of it sent by hand. `GET /kinds` shows `server_only`.
- Module `notifications`: tenants cannot replace the template of `notifications.platform_notice`
  (`notifications.template_locked`).
- `scripts/loadtest.sh` seeds the inbox with `POST /platform-notices`.
