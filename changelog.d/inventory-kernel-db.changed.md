- Module `inventory` reads and writes through the kernel's `db` layer (records through `tenant.db()`, row locks with
  `for_update`, bounded `adjust` for stock) and no longer depends on SeaORM. The REST API, the MCP tools, the error
  codes the module returns and the schema are unchanged. One difference: a race on a unique key that the module does
  not turn into its own error (for example two identical back-in-stock sign-ups at the same moment on PostgreSQL) now
  answers `409` with code `db.unique_violation` instead of `500` `internal_error`; retrying gives the normal answer.
