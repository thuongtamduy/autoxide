- Kernel job queue: `EnqueueOptions::unique_while_pending(key)` holds the deduplication key only while the job
  waits or runs, so work can be queued again once it completed or went to the dead-letter queue (regenerating an
  image variant no longer waits 7 days). `unique_key` keeps its "once" meaning. A key longer than 200 characters is
  now the same clear error on SQLite and Postgres.
- Kernel job queue: a schedule whose period is longer than 7 days no longer runs twice in one period after a worker
  restart; jobs in the dead-letter queue are deleted after 90 days.
