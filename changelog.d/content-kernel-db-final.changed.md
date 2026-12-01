- Module `content` (part 4 of 4): every remaining query — public reads, search index, AI translation and page
  drafts, revision pruning, admin list filters, privacy, sandbox copy — goes through the kernel's `db` layer, and the
  public endpoints use the kernel's HTTP types; the module no longer depends on SeaORM or axum. The jobs that look at
  every tenant (revision pruning, search index catch-up) read through an explicit `AllTenants` handle and work on
  each tenant's own handle. The REST API, the MCP tools, the error codes and the schema are unchanged, except the
  optional body of `publish` (see the upgrade note) and "where is this used" for a record id found in an entry body,
  which now ignores case on PostgreSQL too (it already did on SQLite; ids are stored lowercase).
