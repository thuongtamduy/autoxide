- Missing, retired or unreadable keys answer `500` instead of `503`, with the same codes
  (`kernel.key_store_not_configured`, `kernel.tenant_key_not_initialized`, `db.tenant_key_missing`,
  `kernel.data_key_unreadable`, `kernel.secret_key_required`, `kernel.secret_key_retired`): they are server
  configuration or data faults an operator must fix, not temporary outages that a retry clears. MCP answers a server
  error that has a stable code of its own with that code, as REST does.
