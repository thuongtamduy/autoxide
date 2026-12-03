- Splitting or merging a tenant no longer times out on old jobs or undelivered events of a module that is turned
  off: only its retention jobs are waited for; the rest is marked failed (dead-letter queue, with the reason), and
  the plan warns about it (`relocation_dormant_queue`).
