- Module `support` now uses the kernel's own layers (records through `tenant.db()`, `#[endpoint]` routes, kernel
  time types) and no longer depends on SeaORM, axum, utoipa, validator, jiff or async-trait directly. The REST API,
  the MCP tools, the error codes and the schema are unchanged. Escalating a ticket, handing it to staff and routing a
  new ticket to a team now lock the ticket row while they write it, like the other ticket changes already did, so two
  changes at the same moment on PostgreSQL no longer overwrite each other.
