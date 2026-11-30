- Module `promotions` now reads and writes through the kernel's data layer (records through `tenant.db()`, the
  control-plane handle for the shared law data) and no longer depends on SeaORM directly. The REST API, the MCP
  tools, the error codes and the schema are unchanged. The title search of `GET /api/v1/promotions/promotions?q=`
  now ignores case on PostgreSQL too, as it already did on SQLite.
