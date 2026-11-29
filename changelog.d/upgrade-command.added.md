- `autoxide upgrade` upgrades the main database and every tenant database in one step. It checks
  the upgrade is possible: the oldest release it upgrades from, and the manual steps to confirm with
  `--confirm`. It backs up every database and its files before the first migration
  (`--backup-dir`, or `--no-backup`), migrates, runs the `doctor` checks, and prints a report with
  the way back (`--json` for scripts; `--dry-run` changes nothing). Exit code 3 means some tenant
  databases are left behind.
