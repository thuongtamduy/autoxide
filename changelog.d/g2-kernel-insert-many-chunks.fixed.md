- Kernel data layer (`autoxide_kernel::db`): `insert_many` (and its `on_conflict_*` upserts) no longer fails on
  SQLite with a long list (more than 32 766 bound values in one statement) while the same list works on PostgreSQL.
  Long lists are sent as several statements of at most 10 000 values inside a savepoint, so the insert stays
  all-or-nothing and the transaction stays usable after an error.
