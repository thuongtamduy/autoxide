- Module `notifications`: `POST /api/v1/notifications/messages/email` (MCP tool `send_notification_email`) sends a
  notification by email only, to one user or address, with `cc`, `bcc` and attached files of the `files` module read
  with the caller's rights (checked when asked and again when sent). Blind copies are never shown in responses, the
  send log or exports; the send log shows `cc` and `attachments`. An AI agent's call waits for a person's approval.
