- The cache of `GET /api/v1/kernel/work/counts` and `kernel.count_work` is kept per set of access rights, so two
  credentials of the same person with different permissions (a session and an API key or agent) each get their own
  counts.
- `POST /api/v1/kernel/approvals/{id}/reject` checks that the caller may decide before checking `reason`.
