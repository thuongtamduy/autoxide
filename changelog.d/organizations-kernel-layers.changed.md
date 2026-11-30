- Module `organizations` now uses the kernel's own layers (records through `tenant.db()`, `#[endpoint]` routes,
  kernel time types) and no longer depends on SeaORM, axum, utoipa, validator, jiff or async-trait directly. The
  REST API, the MCP tools, the error codes and the schema are unchanged.
- Kernel: `Find::page_by_keyed` pages a list by a sort column with another UUID column than `id` breaking ties
  (for tables with a composite primary key); `TenantKey` can be that column (trait `db::TieKey`); `page_keyed` still refuses it.
