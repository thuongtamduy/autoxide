- Module `inventory` reads and writes through the kernel's `db` layer (records through `tenant.db()`, row locks with
  `for_update`, bounded `adjust` for stock) and no longer depends on SeaORM; the REST API, the MCP tools, the error
  codes and the schema are unchanged.
