- Module `notifications` now uses the kernel's own layers (records through `tenant.db()`, `#[endpoint]` routes,
  kernel time types, a module manifest) and no longer depends on SeaORM, axum, utoipa, validator, jiff or async-trait
  directly. The REST API, the MCP tools, the error codes, the jobs and the schema are unchanged; the daily cleanup
  sweeps every tenant of a database through the kernel's counted `all_tenants` handle.
- Kernel: `#[derive(Record)]` implements `HasId` only when the `id` field is a plain `Uuid`; a nullable `id`
  (`Option<Uuid>`, a column added to an old table) pages with `page_keyed` / `page_by_keyed`.
