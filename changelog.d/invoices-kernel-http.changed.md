- Module `invoices` now declares itself with `Module::manifest` and uses the kernel's web layer (`#[endpoint]`
  routes); it no longer depends on axum, utoipa, validator or async-trait directly. The REST API, the MCP tools, the
  OpenAPI document and the error codes are unchanged. The e-invoice file (`GET …/documents/{id}/einvoice`) now also
  sends `Content-Disposition: attachment; filename="einvoice-<id>.xml"` (or `.pdf`) and `Cache-Control: no-store`.
