- Sixteen built-in notifications, each to the people who can act on it (at the unit concerned) or to the person who
  started the work: import and export finished or failed, a role, an API key or an organization unit waiting for approval, a data subject
  request put in your charge, a personal data breach recorded, webhook deliveries failing, a file the virus scanner
  could not check, the tenant's own mail server failing, a domain that stopped working, an audit log that no longer
  verifies, an API key of a service account or a SCIM token that expires soon. See `docs/NOTIFICATIONS.md`.
- Event `webhooks.endpoint_failing`: deliveries to an endpoint started to fail, long before the server turns it off.
- Event `mail.smtp_failing`: the tenant's own SMTP server keeps failing.
- `If-Match` on `DELETE /webhooks/{id}` and on `DELETE /notifications/templates/{kind}/{channel}/{locale}/draft` and
  `/published` (`version` in the MCP tools `update_endpoint`, `delete_endpoint` and
  `delete_notification_template_draft`); the matching reads and writes carry an `ETag`.
