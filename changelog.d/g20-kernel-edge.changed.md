- Kernel (Rust): `JobContext::sweep_all_tenants(&CrossTenant)` sweeps every tenant of the database a job of the whole
  database runs on, with a reason the job's module declares in `Manifest::cross_tenant`; it is refused for a job of one
  tenant and for an undeclared reason. `JobContext::for_tenant` / `for_database` take a `&'static str` kind, accept no
  cross-tenant reason until `declared_by(&manifest)` loads the module's own manifest, and are public only with the
  feature `testing` (the test kit); `cargo autoxide check` reports them in module code outside tests (rule
  `tenant-context`). The `cargo autoxide new` template uses `sweep_all_tenants` with a declared reason.
- Kernel (Rust): `Database::connect`, the raw connections of `Database` (`read`, `write`, `begin_write`,
  `begin_snapshot`), `database::statement`, `DatabaseConfig::read`, `DatabaseUrl::expose`, `ConfigSource::load` /
  `get` and `unstable::config::Config::read` are public only with the feature `host` (the binary and the test kit),
  no longer with `unstable`.
