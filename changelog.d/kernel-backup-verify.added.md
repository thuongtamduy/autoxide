- Backups record the SHA-256 of `database.sqlite` and of every stored file in `backup.json` (manual, `--all` and
  scheduled backups alike). `autoxide backup verify <dir>` checks a backup without a database or configuration and
  names the first missing, extra or damaged file; `autoxide restore` runs the same check before it touches the target,
  so a copy damaged in storage or in transit is refused instead of restored. Backups made before this release are
  checked for their file count and size only.
