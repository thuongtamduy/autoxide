- Module `plans` now declares itself with `Module::manifest` and uses the kernel's web layer (`#[endpoint]`
  routes) and time types; it no longer depends on axum, utoipa, validator, jiff or async-trait directly. The REST
  API, the MCP tools, the OpenAPI document and the error codes are unchanged. A store notification body over the
  route's limit is now answered with the standard problem body (`payload_too_large`). The billing profile and the
  provisioning request check the email address with the kernel's rule (`autoxide_kernel::email`), which also asks
  for a dot in the domain.
- `StorePurchases::notification` (app store connectors) takes the kernel's `http::Headers` instead of the HTTP
  library's header map.
