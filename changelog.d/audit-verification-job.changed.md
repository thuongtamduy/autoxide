- Module `audit`: checking the hash chain runs as job `audit.verify_chain` instead of inside the request.
  `POST /api/v1/audit/verification` (tool `audit.verify_chain`) queues a check and answers `202` with the previous
  result and `pending: true`; `GET /api/v1/audit/verification` (new tool `audit.get_verification`) returns the latest
  result (`intact`, `broken` or `unchecked`, `checked_at`, `pending`). Results are kept signed in the new table
  `audit_verification` (migration `m0004_verification`).
