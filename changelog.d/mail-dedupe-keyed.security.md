- Module `mail`: the dedupe key of a `cc` / `bcc` copy in the job queue holds a keyed hash (HMAC with the tenant's
  derived key) of the address instead of a plain SHA-256 that anyone could test a guessed address against. Dedupe keys
  made before a root key rotation (copies, mail with a private recipient) still stop the same mail queued again while
  the old key is configured. A copy queued by an earlier version within the 7 days before the upgrade is not
  recognized, so sending the same mail again across the upgrade can send that copy twice.
- Module `mail`: a spam complaint reported through the server's shared SMTP connector
  (`MailFeedback::record_for_message`) about a mail of the tenant sent to another address (forwarded) is recorded in
  that tenant's bounce list by address; a hard bounce in that case, and any report about a mail the tenant's log no
  longer has, are still ignored.
