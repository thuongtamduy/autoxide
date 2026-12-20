- A tenant's own view of a split / merge it asked for no longer shows job and event queues (their waiting work counted
  mail whose sender hid the recipient), nor the tables that follow an unexported table at any depth (`follow` it, are
  `referenced` by it or `handled_by` it). Tables that `follow` or are `handled_by` an unexported table are also left out
  of the tenant's data export; `referenced` tables stay in it.
- Jobs can be queued hidden from the tenant's staff (`EnqueueOptions::hidden`); `mail` hides the jobs of mail with a
  private recipient. A hidden job that failed for good is left out of the dead-letter list and cannot be retried there
  (404); operators still see and retry it with `autoxide jobs failed` / `retry`, which records no event in the tenant.
  A hidden job cannot be tracked (`GET /api/v1/kernel/jobs`).
