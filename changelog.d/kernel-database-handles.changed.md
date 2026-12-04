- Kernel (breaking for code outside a module): `Database::read()`, `write()`, `begin_write()`,
  `begin_snapshot()` and `database::statement` return SeaORM types, so they are now reachable outside
  the kernel only with the `unstable` feature. `Database::ping()`, `server_version()` and `close()`
  return the kernel's `Error`. A raw SeaORM connection is no longer an `autoxide_kernel::db::Executor`:
  kernel functions that join a transaction (`Outbox::record`, `Principal::require_at`, `OrgTree`, job
  enqueueing…) take a handle of `db` (`tenant.db().begin_write()`, `tenant.db().read()`…), and
  `Executor` is sealed. Tests that mix hand-written SQL with such a function use the test kit's handle
  across every tenant (`autoxide_testkit::all_tenants(&database).begin_write()`), whose `sql(…)` runs the
  hand-written statements on the same transaction.
