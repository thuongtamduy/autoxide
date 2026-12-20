- A tenant's own view of a split / merge it asked for no longer shows job and event queues (their waiting work counted
  mail whose sender hid the recipient), nor the tables that follow an unexported table (`follow`, `referenced`, at any
  depth): those are now unexported automatically.
- Jobs can be queued hidden from the tenant's staff (`EnqueueOptions::hidden`); `mail` hides the jobs of mail with a
  private recipient. A hidden job that failed for good is left out of the dead-letter list and cannot be retried there
  (404); operators still see it with `autoxide jobs failed`.
