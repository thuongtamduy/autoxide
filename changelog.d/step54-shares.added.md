- Record shares: a module can let one kind of its records be shared (`StartContext::shareable`, relations such as
  `viewer` / `editor`) with a person, a role or an organization unit, optionally until a date —
  `GET/POST /api/v1/kernel/shares`, `DELETE /api/v1/kernel/shares/{id}`, `GET /api/v1/kernel/shares/kinds` and MCP
  tools. A share widens which records a permission reaches, never adds a permission, and nobody can share access they
  lack. The `notes` sample module supports it.
- API keys limited to selected records: `records` when creating a key (`POST /api/v1/auth/api-keys`); such a key
  (`records_only: true`) reaches only those records on every shareable kind, and keeps them when rotated.
