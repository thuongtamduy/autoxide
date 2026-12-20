- Missing or unreadable keys answer `500` instead of `503`, with the same codes (`kernel.key_store_not_configured`,
  `kernel.tenant_key_not_initialized`, `db.tenant_key_missing`, `kernel.data_key_unreadable`): they are server
  configuration or data faults an operator must fix, not temporary outages that a retry clears.
