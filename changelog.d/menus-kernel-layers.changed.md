- Module `menus` now uses the kernel's own layers (records through `tenant.db()`, `#[endpoint]` routes, kernel time
  types) and no longer depends on SeaORM, axum, utoipa, validator, jiff or async-trait directly. The REST API, the
  MCP tools, the error codes and the schema are unchanged; the public menu answers with `Cache-Control: public,
  max-age=0` instead of `no-cache` when its cache is turned off.
