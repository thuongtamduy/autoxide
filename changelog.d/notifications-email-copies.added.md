- Module `notifications`: `POST /api/v1/notifications/messages/email` (MCP tool `send_notification_email`) sends a
  notification by email only, to one user or address, with `cc`, `bcc` and attached files of the `files` module read
  with the caller's rights. Every input problem, including files the caller cannot view and the `mail` module's limits,
  is reported at once. The subject and text are built when the request is accepted, so a later template change does not
  change the email, even when retried. An AI agent's call waits for a person's approval. The event
  `notifications.email_requested` records who asked, the kind, the number of recipients and the file ids. Blind copy
  addresses never appear in notifications' responses, send log, events or exports; once handed to the `mail` module
  they follow its rules (masked in its mail log, never in a header).
- Module `mail`: `autoxide_mail::api::MailCheck` checks a mail against the sending rules (addresses, limits,
  attachments) without queuing it.
