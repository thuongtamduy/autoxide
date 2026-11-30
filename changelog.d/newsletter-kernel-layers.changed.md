- Module `newsletter` now uses the kernel's own layers (records through `tenant.db()`, `#[endpoint]` routes,
  kernel time types) and no longer depends on SeaORM, axum, utoipa, validator, jiff or async-trait directly. The
  REST API, the MCP tools, the error codes and the schema are unchanged.
- Kernel: `http::Queued` answers `202 Accepted` with no body (for a request handed to a queue with nothing to report yet).
