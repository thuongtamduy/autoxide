- Module `mail`: each tenant sends at most `AUTOXIDE_MAIL_TENANT_PER_MINUTE` (default 60) and
  `AUTOXIDE_MAIL_TENANT_PER_HOUR` (default 1000) mails; more wait in the queue instead of being dropped or counted as
  failed attempts. Plans set their own level with the limits `mail.rate_per_minute` / `mail.rate_per_hour`; a tenant
  lowers its own with the settings `mail.rate.per_minute` / `mail.rate.per_hour`.
- Job queue (experimental, `autoxide_kernel::unstable::job::Deferred`): a runner returns `Err(Deferred::until(at).into())` to put its job off until a given time
  without counting the run, so a job waiting for a rate limit never reaches the dead-letter queue.
- Module `mail`: a log of every outgoing mail (`GET /api/v1/mail/messages`, `GET /api/v1/mail/messages/{id}`, MCP
  tools `mail.list_mail_messages` / `mail.get_mail_message`, permission `mail.messages.read`): masked recipient,
  template, status (`queued`, `waiting`, `sent`, `failed`, `bounced`, `complained`, `skipped`), times and provider
  code — never the subject or body. Filter by status, time and recipient (keyed hash); rows are deleted after
  `AUTOXIDE_MAIL_MESSAGE_RETENTION_DAYS` (default 90).
