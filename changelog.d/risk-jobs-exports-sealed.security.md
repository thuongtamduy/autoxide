- Tenant settings declared secret are only read sealed: a plain-text row for such a setting is an error, not a value.
- Tenant data export: modules declare secret columns with `Manifest::secret_columns` (left out: `orders_pickups.code`,
  `auth_passkey_ceremony.state`), and sealed values nested in JSON text are written as `null`.
- Splitting / merging a tenant stops with an error when a column declared sealed holds plain text, instead of copying
  it silently; `Relocation::sealed_when` declares a column sealed only where a boolean column is true (tenant settings).
