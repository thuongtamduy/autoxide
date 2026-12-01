- Module `customers` now uses the kernel's own layers (records through `tenant.db()`, `#[endpoint]` routes, kernel
  time types, a module manifest) and no longer depends on SeaORM, axum, utoipa, validator, jiff or async-trait
  directly. The REST API, the MCP tools, the error codes, the jobs and the schema are unchanged; balance changes keep
  their non-negative bounds and row locks, and the sweeps across tenants go through the kernel's counted
  `all_tenants` handle.
- Kernel: `OrgTree::subtree` gives the `db` layer's condition "in this branch of the organization tree" (it carries
  the tenant; another tenant's handle refuses it); `contains` / `starts_with` (ignoring case) now also take a
  nullable text column, through the same `Text` bound as `contains_verbatim` (`NULL` never matches).
