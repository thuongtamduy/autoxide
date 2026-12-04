- MCP `resources/read` and `prompts/get` now count against the tenant's `kernel.api_requests` quota and the per-tenant
  request rate limit, like `tools/call`: past the limit they return the same `quota_exhausted` / `tenant_rate_limited`
  error in the JSON-RPC error data.
