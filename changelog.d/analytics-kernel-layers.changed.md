- Module `analytics` now uses the kernel's own layers (records through `tenant.db()`, grouped reads and ranked pages
  of the `db` layer, `#[endpoint]` routes, kernel time types) and no longer depends on SeaORM, axum, utoipa,
  validator, jiff or async-trait directly. The REST API, the MCP tools, the error codes and the schema are unchanged.
