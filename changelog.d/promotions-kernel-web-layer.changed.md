- Module `promotions` declares itself with `Module::manifest` and uses the kernel's web layer (`#[endpoint]` routes,
  kernel `Schema` / `Params` / `Validate`) and time types; it no longer depends on axum, utoipa, validator, jiff or
  async-trait directly. The REST API, the MCP tools and the error codes are unchanged; a CSV download now also
  carries the UTF-8 file name (`filename*`) in `Content-Disposition`.
