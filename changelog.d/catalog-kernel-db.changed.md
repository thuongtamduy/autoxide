- Module `catalog` (part 2): every query goes through the kernel's `db` layer (`#[derive(Record)]`, `tenant.db()`,
  all-tenant jobs through a named all-tenants handle); the module no longer depends on SeaORM. The REST API, the MCP
  tools, the error codes and the schema are unchanged, with two small fixes on paid digital downloads: a `Range`
  outside the file now answers `416` with `Content-Range: bytes */<size>`, and a stored file type that cannot be sent
  as a header is served as `application/octet-stream` instead of failing with `500`.
