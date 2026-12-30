- A tenant suspended, made read-only or deleted while the server was still waiting for the body of a
  request: the request is refused as if the tenant had been in that state from the start, and nothing is
  written for it. This holds for JSON bodies, raw bodies, uploads and MCP calls, and for the layers that read
  the body first (idempotency keys, approval requests).
- `kernel_cross_tenant_access_total` counts one access for each inbound webhook call instead of two.
