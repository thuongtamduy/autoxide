- Module `notifications`: sending a notification by hand to a raw email address or phone number (`POST /messages`,
  `POST /messages/email` and their MCP tools), or with `cc` / `bcc`, needs the new permission
  `notifications.send_external`; with `notifications.send` alone a manual notification reaches only users of the
  tenant. Retrying such a message (`POST /messages/{id}/retry`, `retry_message`) needs it too. Give
  `notifications.send_external` to roles that must email people outside the tenant.
- Module `notifications`: when an account is locked out because someone else may have held it (`auth.access_revoked`,
  reason `locked_out`), its notification preferences and delivery settings go back to the defaults.
- Module `notifications`: the decision to send (preferences, registered devices and browsers) and the content sent
  (published template, branding, the template version of a test send) read the latest commit, not a read replica that may lag.
