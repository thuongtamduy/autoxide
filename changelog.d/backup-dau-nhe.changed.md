- Scheduled backups wait `AUTOXIDE_BACKUP_FIRST_DELAY_MINUTES` (default 10, plus up to a quarter of random jitter,
  never more than half the interval) after a process starts before they run. They can copy rows in batches that rest
  between them, keeping `AUTOXIDE_BACKUP_SPEED_PERCENT` of the time (default 50 on SQLite, 100 on PostgreSQL); the
  backup is still read in one snapshot. `autoxide backup` and `autoxide upgrade --backup` keep copying at full speed.
