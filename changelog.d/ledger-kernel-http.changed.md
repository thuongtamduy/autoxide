- Module `ledger` now declares itself with the kernel manifest, serves its routes with `#[endpoint]`, and uses the
  kernel time and schema types. It no longer depends directly on axum, utoipa, validator, jiff or async-trait;
  its queries move to the kernel data layer in a later change. The REST API, the MCP tools and the error codes
  are unchanged. Webhook receivers now answer a body over `AUTOXIDE_LEDGER_WEBHOOK_MAX_BYTES` with the standard
  problem body (`payload_too_large`, naming the limit), as the API description already said. A request body
  that grows past its limit while it is read (no `Content-Length`) now names the limit in `payload_too_large` too.
