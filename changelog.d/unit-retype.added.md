- Module `organizations`: `PATCH /api/v1/organizations/units/{id}` (and MCP tool `update_unit`) takes `unit_type` to
  change a unit's type (needs `organizations.units.write`; not the root, not `tenant`). The unit then counts against
  the new type's limit (`organizations.units.<type>`, `limit_exceeded` when full) and frees a slot of the old one; the
  event `organizations.unit_updated` carries both types.
