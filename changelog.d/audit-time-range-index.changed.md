- Module `audit`: the `from` / `to` filters of `GET /api/v1/audit` (and the export and MCP tool) find the range on the
  `(tenant_id, id)` index, so a wide range with `limit=50` reads one page instead of sorting the whole range; migration
  `m0003_drop_occurred_index` drops the unused `audit_entry_occurred_idx`.
