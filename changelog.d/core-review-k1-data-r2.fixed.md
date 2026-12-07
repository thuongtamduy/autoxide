- Kernel `db`: an upsert that updates on a collision (`on_conflict_update`, `on_conflict_set`) refuses two rows with the
  same target key with the same error on SQLite and PostgreSQL (PostgreSQL used to fail with its own error, SQLite
  updated the row twice).
- Scheduled backups: one database that cannot be backed up no longer stops the round; each round starts with the
  database whose last good backup is the oldest, so a round cut short no longer leaves the same databases out every time.
- Offline sync: expired change rows are purged in batches.
- Module `newsletter`: with a read replica, a sending job no longer marks a campaign `sent` without sending (it did not
  see the recipients just prepared), stops at once when paused, and skips an address suppressed or unsubscribed a moment
  ago; changing a campaign's state reads the latest version.
- Module `compliance`: updating a breach while the read replica lags no longer writes back fields changed a moment
  before (lost update).
