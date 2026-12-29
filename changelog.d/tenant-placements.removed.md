- Placements: a database, and file storage, for some tenants only. Every tenant is in the one database (`DATABASE_URL`) and the one file
  storage, told apart by `tenant_id`; `AUTOXIDE_TENANCY_MODE=single|multi` stays. A customer who must have a database of their own
  gets an installation of their own.
  - Commands `placement add`, `placement list`, `placement check` and `placement storage`; `--all` of `migrate up`, `migrate status` and
    `backup`; `--placement` of `restore` and `tenant create`; `--parallel` of `upgrade`, its exit code `3` and its outcome `partial`.
    `migrate`, `backup`, `restore`, `upgrade`, `rollback` and `doctor` work on the one database.
  - REST `/api/v1/kernel/placements`, `/api/v1/kernel/placements/migrations` and `/api/v1/kernel/placements/migrations/{id}`; `placement` when
    creating a tenant and in what is returned about one; `placement_kind`, `schema_state` and `expand=placement` of
    `GET /api/v1/kernel/tenants`.
  - MCP tools `kernel.list_placements`, `kernel.list_placement_migrations`, `kernel.migrate_placements` and `kernel.get_migration_run`.
  - The permission `kernel.placements.read`; the settings `AUTOXIDE_TENANCY_MAX_OPEN_DATABASES`, `AUTOXIDE_TENANCY_WRITE_CONNECTIONS`,
    `AUTOXIDE_TENANCY_READ_CONNECTIONS`, `AUTOXIDE_TENANCY_SQLITE_DIR`, `AUTOXIDE_WORKER_PLACEMENTS`, `AUTOXIDE_UNCHECKED_PLACEMENTS` and
    `AUTOXIDE_METRICS_MAX_DATABASE_LABELS`; the metric
    `kernel_placement_failures_total`; the error codes `tenant_placement_*` and `kernel.migration_run_*`.
  - The tables `kernel_placements` and `kernel_migration_runs`; in module `files`, the columns `copied_from` and `lent_elsewhere`.
  - `upgrade --json` reports the one database: `pending`, `applied` and `recent_backup` at the top level; `databases`, `recent_backups`,
    `earlier_backup`, `continues_earlier` and `parallel` are gone. `backup.json` no longer has `placement` and `placements`; `restore` refuses the backup of a
    single tenant's database. The `secrets` commands and `doctor` name a place `table.column`, without `main: `.
- **Breaking (Rust), for modules in their own repository.** `TenantDirectory::{every_database, tenant_homes, every_file_store,
  shared_file_store}`, `JobContext::sweep_database_of`, `Schedule::on_control_only`, `TenantContext::{own_storage, with_storage, schema_ready}` and
  `unstable::tenancy::{DatabaseSweep, FileStore, TenantHomes, Placement, PlacementId, PlacementKind, WorkerPlacements, MAIN_PLACEMENT,
  PLACEMENT_URL}` are gone, and so are `StorageOpener`, `StorageLocation`, `S3Location` and `MemoryStorageOpener`: there is one file storage, `context.require::<dyn Storage>()`.
  Work on every tenant with `for_each_tenant` of a schedule, `TenantDirectory::every_tenant` (`living`, once `TenantHomes::living`), or `sweep_all_tenants` of `TenantDirectory` and `JobContext`.
  `TenantContext::new` and `DormantContext::share_storage` take one argument less. `autoxide_testkit`: `tenant_dedicated` and `placement` of the
  `TestApp` builder and `TestApp::set_placement_storage`; use `tenant`.
