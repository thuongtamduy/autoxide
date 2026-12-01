- Module `tax` now uses the kernel's own layers (records through `tenant.db()` and the control-plane handle,
  `#[endpoint]` routes, the manifest, kernel time zones) and no longer depends on SeaORM, axum, utoipa, validator or
  async-trait directly. Tax results, rates and rules with their dates, the REST API, the MCP tools, the error codes
  and the schema are unchanged; `autoxide_tax::api` is unchanged.
