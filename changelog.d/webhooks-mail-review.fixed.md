- Module `webhooks`: a delivery whose job gave up before recording a result (a secret that cannot be opened,
  a database error, a worker that stopped) is marked `failed` instead of staying `pending` forever, so it can
  be redelivered and is cleaned up after 30 days.
- Module `webhooks`: retries now span about two hours as documented (13 attempts); with 12 they stopped
  after about 68 minutes. Old deliveries are removed in small batches, not in one long write.
- Module `webhooks`: the 2 048-character limit of an endpoint address is checked on the encoded address that
  is stored (non-ASCII characters take several); a longer one was a server error on PostgreSQL and was stored
  on SQLite.
- Module `mail`: `mail.connection.smtp.from` must be a mailbox when it is saved (422); a wrong value used to
  be stored and made every mail of the tenant fail when sent.
- Module `mail`: a mail queued before its address was suppressed (for example during a bulk send whose first
  mails bounced) is no longer sent; the job checks the suppression list again when it sends.
