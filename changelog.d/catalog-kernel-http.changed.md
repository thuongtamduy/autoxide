- Module `catalog` (part 1): its REST endpoints are declared with the kernel's `#[endpoint]` and `routes!`, its inputs
  with the kernel's `Schema` / `Params` / `Validate`, its responses with the kernel's types (`PublicCache`,
  `StreamedDownload`, `NoContent`), its times with the kernel time types, and the module is declared with
  `Module::manifest`; it no longer depends on axum, utoipa, validator, jiff or async-trait directly. The REST API, the
  MCP tools, the error codes and the schema are unchanged.
