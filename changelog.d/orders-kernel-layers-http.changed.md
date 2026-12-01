- Module `orders` declares itself with a module manifest, serves its REST endpoints through the kernel's
  `#[endpoint]` layer and uses the kernel time types; it no longer depends on axum, utoipa, validator, jiff or
  async-trait directly. The REST API, the MCP tools, the error codes and the jobs are unchanged; its queries move to
  the kernel's `db` layer in a later change.
- OpenAPI of `orders`: the 59 endpoints that need sign-in now declare it (`security`: bearer or API key) and the
  writes list the optional `Idempotency-Key` header, as every other module's endpoints do; they always required
  sign-in and honoured the header, only the description was missing.
