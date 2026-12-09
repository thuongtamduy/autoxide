- Kernel `db`: an upsert that updates on a collision (`on_conflict_update`, `on_conflict_set`) refuses two rows with the
  same target key with the same error on SQLite and PostgreSQL (PostgreSQL used to fail with its own error, SQLite
  updated the row twice).
- Scheduled backups: one database that cannot be backed up no longer stops the round; each round starts with the
  database tried longest ago, so a round cut short no longer leaves the same databases out every time.
- Offline sync: expired change rows are purged in batches.
