- Module `mail`: the dedupe key of a `cc` / `bcc` copy in the job queue holds a keyed hash (HMAC with the tenant's
  derived key) of the address instead of a plain SHA-256 that anyone could test a guessed address against. Dedupe keys
  made before a root key rotation (copies, mail with a private recipient) still stop the same mail queued again while
  the old key is configured. A copy queued by an earlier version whose job is still pending, or completed within the 7
  days before the upgrade, is not recognized, so sending the same mail again across the upgrade can send that copy
  twice.
