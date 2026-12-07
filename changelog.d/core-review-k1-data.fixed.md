- Kernel `db`: `Col::is_in` accepts a list of any length. A long list of UUIDs, integers or text (over a thousand
  values, no `NULL`) is sent as one parameter, so closing a ledger period with tens of thousands of accounts no longer
  fails on the databases' limit on parameters per statement (32 766 on SQLite, 65 535 on PostgreSQL).
- Kernel `db`: `Find::page_tiers` no longer drops a row from every later tier when an earlier tier is a condition on a
  nullable column; the rows returned match the total.
- Migrations read their history on the main database, not on the read replica (`DATABASE_READ_URL`): a lagging replica
  no longer makes `migrate up` run an applied migration again. On SQLite a migration takes the write lock when it
  starts, so a data step that reads before it writes no longer fails when another process writes in between.
- Offline sync: the change feed reads the main database, so a lagging read replica can no longer hide a change the
  returned cursor then skips for good.
- Search index: two sync jobs of the same record running at once no longer leave the older version (and its old node)
  in the index; a source that returns the same document twice no longer breaks the batch; a filter value longer than
  200 characters matches its own document; a locale over 16 characters or a kind or filter name over 64 characters is
  refused the same way on SQLite and PostgreSQL; search text is limited to 200 characters.
- Backups: the temporary copy of the database is removed when a backup is cancelled midway (job timeout, shutdown);
  a backup to a directory refuses a file key that would write outside it; backups and data copies read the main
  database, not a lagging read replica; scheduled pruning never deletes a backup pinned while it ran, and the upgrade
  pins the newest good backup even when the replica has not seen it yet.
- The runtime tenant guard and the startup schema check read the schema on the main database, so a table just created
  by a migration is guarded (and found) even when the read replica lags.
- Tenant moves on SQLite: a unique index with an expression column is skipped entirely, as on PostgreSQL, instead of
  being read as unique on its remaining columns.
- Direct uploads: a SHA-256 written with `+` signs is refused.
