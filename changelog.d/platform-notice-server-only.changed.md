- Module `notifications`: `notifications.platform_notice` is sent only by `POST /platform-notices`. `POST /messages`,
  `POST /messages/email` and the MCP send tools refuse it (422, `automatic` on `kind`), and tenants cannot replace
  its template (`notifications.template_locked`).
