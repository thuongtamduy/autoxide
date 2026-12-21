- Test kit: `TestDatabase::run_upgrade(module, released, seed, check)` tests a module's newer migrations on data
  written in the shape of a released version, on SQLite and PostgreSQL: migrate to `released`, seed, upgrade, check,
  revert like `autoxide rollback --to` (the schema must match the released one), upgrade again, check again.
- Test kit: `TestDatabase::statements(work)` returns the SQL statements `work` ran through any `Database` opened from
  the test database (`connect()` or a `TestApp` built on it), to pin statement counts and catch N+1 in service tests
  as well as in requests.
