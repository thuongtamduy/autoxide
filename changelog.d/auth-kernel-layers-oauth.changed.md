- Module `auth`, OAuth for MCP clients: the authorization server (`/api/v1/auth/oauth/…`, the consent API and the
  `oauth-grants` endpoints) and its queries now use the kernel's own layers (`#[endpoint]` routes, records through
  `tenant.db()`, kernel time types). No query of the module runs on a `db` handle through the old SeaORM bridge any more.
  The REST API, the RFC 6749 / 7591 / 7009 / 8693 wire formats, the error codes and the schema are unchanged.
- Kernel: `http::Body` reads a request body as raw bytes (within the body limit), `http::Redirect` answers `302 Found`
  with a `Location`, and the experimental `unstable::http::Reply` sends a body whose shape another standard fixes
  (status, JSON, headers) without turning errors into Problem Details.
