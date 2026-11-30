- Module `customers` now uses the kernel's own layers (records through `tenant.db()`, `#[endpoint]` routes, kernel
  time types, a module manifest) and no longer depends on SeaORM, axum, utoipa, validator, jiff or async-trait
  directly. The REST API, the MCP tools, the error codes, the jobs and the schema are unchanged; balance changes keep
  their non-negative bounds and row locks, and the sweeps across tenants go through the kernel's counted
  `all_tenants` handle.
- Kernel: `OrgTree::subtree` and `TagIndex::tagged` give the `db` layer's condition for "in this branch" and "has these
  tags"; `contains` / `contains_verbatim` also work on a nullable text column (`NULL` never matches).
