- Module `auth`, API keys: the API-key endpoints (`/api/v1/auth/api-keys…`, `/api/v1/auth/all-api-keys…`) and their
  queries now use the kernel's own layers (`#[endpoint]` routes, records through `tenant.db()`, kernel time types). The
  REST API, the MCP tools, the error codes and the schema are unchanged.
- Kernel: `Routes::no_store` marks every response of a set of routes, errors included, with `Cache-Control: no-store`.
