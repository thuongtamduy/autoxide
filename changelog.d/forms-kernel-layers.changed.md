- Module `forms` moved to the kernel's layers (manifest, `db` records, `#[endpoint]` routes, kernel `Validate`);
  it no longer depends on `axum`, `sea-orm`, `jiff`, `utoipa`, `utoipa-axum`, `validator` or `async-trait`.
  Behaviour, error codes, the OpenAPI document and the schema are unchanged.
- Kernel `http`: `JsonSchema` (a schema written as JSON for `#[schema(schema_with = …)]`, without naming
  `utoipa`).
