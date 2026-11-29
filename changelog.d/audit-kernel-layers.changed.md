- Module `audit` now uses only the kernel's layers (no SeaORM, `axum`, `utoipa`, `validator`, `jiff` or
  `async-trait`). The audit log, its hash chains, `autoxide doctor`'s chain check, tenant split and merge, the API
  and the MCP tools behave as before.
