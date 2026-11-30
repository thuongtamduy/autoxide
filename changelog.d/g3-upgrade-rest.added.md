- `autoxide upgrade --parallel N` migrates up to N tenant databases at the same time (default 2; always 1 when the
  main database is SQLite), and records the tenant part as a migration run of kind `upgrade` with the releases it goes
  from and to (`GET /api/v1/kernel/placements/migrations`).
- `autoxide upgrade --backup recent` takes no backup and instead requires a good scheduled backup, newer than
  `--backup-max-age-hours` (default 24), of each database it migrates; the report lists them under `recent_backups`.
- `autoxide doctor` says when a newer release is out (line `update`, a warning): one HTTPS request to the project's
  GitHub page, at most 3 seconds, sending nothing about the installation. Turn it off with
  `AUTOXIDE_UPDATE_CHECK=false`.
