- `autoxide upgrade --parallel N` migrates up to N tenant databases at the same time (default 2; always 1 when the
  main database is SQLite), and records the tenant part as a migration run of kind `upgrade` with the releases it goes
  from and to (`GET /api/v1/kernel/placements/migrations`).
- `autoxide upgrade --backup recent` takes no backup and instead requires a good scheduled backup, newer than
  `--backup-max-age-hours` (default 24) and still in the file storage, of each database it migrates; the report lists
  them under `recent_backups`, and they are pinned for 30 days (new column `kernel_backups.pinned_until`) so
  `AUTOXIDE_BACKUP_KEEP` cannot delete the way back.
- `autoxide upgrade` takes over a tenant-database migration run queued from the API meanwhile; with `--parallel`,
  tenant databases on the same database are migrated one after the other; a rerun after `partial` keeps the release it
  came from and names the first run's backup (`earlier_backup`, new column `kernel_migration_runs.backup`).
- `autoxide doctor` says when a newer release is out (line `update`, a warning): one HTTPS request to the project's
  GitHub page, at most 3 seconds, sending nothing about the installation. Turn it off with
  `AUTOXIDE_UPDATE_CHECK=false`.
- `autoxide rollback --to` a release from before multi-tenancy (0.14) no longer refuses because of scheduled jobs: rows
  that belong to the whole database (`NO_TENANT`) are kept when the tenant column is removed, except a copy that repeats
  a unique key of the default tenant's row (the same scheduled job twice), which is dropped; when such copies exist in a
  table that other tables refer to, the rollback refuses instead.
- `autoxide rollback --dry-run` no longer fails on a revert that needs a data upgrade reverted first (which only the
  real rollback runs): it lists it as "Not measured", and the real rollback then needs `--accept-data-loss`.
