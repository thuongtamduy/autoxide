- Module `mail`: the dedupe key of a `cc` / `bcc` copy in the job queue holds a keyed hash (HMAC with the tenant's
  derived key) of the address instead of a plain SHA-256 that anyone could test a guessed address against. Dedupe keys
  made before a root key rotation (copies, mail with a private recipient) still stop the same mail queued again while
  the old key is configured.
- Module `mail`: a spam complaint reported through the server's shared SMTP connector
  (`MailFeedback::record_for_message`) about a mail no longer in the tenant's log is recorded in that tenant's bounce
  list by address, as the tenant's own `POST /api/v1/mail/feedback` does; a hard bounce in that case is still ignored.
