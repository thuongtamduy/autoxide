- Test kit: `TestDatabase::freeze_reads` makes the reads of a `Database` lag like a read replica that stopped
  replicating (on SQLite and PostgreSQL), to test code that must read the latest commit (`read_latest()`).
- Offline sync: `SyncLog::moved` records a record that changed node or owner, so a device that could read it only at
  the old place gets a deletion mark.
- Migrations: `Migrator::where_installed_modules` lists the modules applied only where installed.
