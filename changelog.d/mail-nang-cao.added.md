- Module `mail`: `POST /api/v1/mail/test` (permission `mail.test`, MCP tool `mail.send_test_mail`) queues a fixed
  test mail through the tenant's real delivery path; at most 10 an hour per tenant (`mail.test_throttled`).
- Module `mail`: spam complaints and provider-reported hard bounces are recorded in the bounce list through a
  neutral contract: the trait `autoxide_mail::api::MailFeedback` for provider connectors in the server, or
  `POST /api/v1/mail/feedback` (permission `mail.feedback.write`) from outside. A complaint suppresses the address
  at once.
- Module `mail`: `POST /api/v1/mail/bounces/suppress` suppresses an address by hand; every record shows why it is
  suppressed (`suppressed_reason`: `bounces`, `complaint` or `manual`), and `mail.address_suppressed` carries the
  `reason`.
- Module `mail`: MCP tools for the bounce list (`mail.list_mail_bounces`, `mail.get_mail_bounce`,
  `mail.get_mail_bounce_stats`, `mail.release_mail_bounce`, `mail.suppress_mail_address`,
  `mail.delete_mail_bounce`), and a guide, `docs/guides/mail.md`.
