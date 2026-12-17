- Kernel: every retention clean-up (finished jobs, tracked job runs, the request log, change rows, one-time tokens,
  limiter keys) deletes in batches of 1 000 rows through one kernel function; the kernel's own clean-ups commit each
  batch on its own, so a first clean-up after a long pause no longer holds SQLite's single writer for one huge
  statement.
