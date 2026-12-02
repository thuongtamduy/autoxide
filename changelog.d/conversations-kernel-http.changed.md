- Module `conversations` now declares itself with `Module::manifest` and uses the kernel's web layer
  (`#[endpoint]` routes, `Headers`, `RawBody`, `StreamedDownload`) and time types; it no longer depends on axum,
  utoipa, validator, jiff or async-trait directly. The REST API, the MCP tools, the OpenAPI document and the error
  codes are unchanged. A call recording download now also sends `Content-Disposition: attachment`.
- Kernel: `VoiceProvider::verify_webhook` takes the kernel's `http::Headers` instead of the HTTP library's header
  map, so a voice connector needs no HTTP library type.
