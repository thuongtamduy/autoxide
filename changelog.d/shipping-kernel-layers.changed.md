- Modules `shipping` and `ghn` now use the kernel's own layers (records through `tenant.db()`, `#[endpoint]`
  routes, kernel time types and `http::Headers`) and no longer depend on SeaORM, axum, utoipa, validator, jiff or
  async-trait directly. The REST API, the MCP tools, the error codes and the schema are unchanged, except that
  `GET /api/v1/shipping/shipments/{id}/label` now also sends `Content-Disposition: attachment` with a file name
  (`label-<shipment id>.pdf`).
