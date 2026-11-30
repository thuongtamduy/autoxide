- Module `promotions` declares itself with `Module::manifest` and uses the kernel's web layer (`#[endpoint]` routes,
  kernel `Schema` / `Params` / `Validate`) and time types; it no longer depends on axum, utoipa, validator, jiff or
  async-trait directly. The REST API, the MCP tools and the error codes are unchanged; a CSV download now also
  carries the UTF-8 file name (`filename*`) in `Content-Disposition`.
- Kernel: `PublicCache::revalidate(body)` answers a public read whose content can change at any time with
  `Cache-Control: public, no-cache`, which the cache layer turns into the configured CDN policy.
