- Module `media` moved to the kernel's layers (manifest, `db` records, `#[endpoint]` routes, kernel `Validate`,
  `time::Duration`); it no longer depends on `axum`, `sea-orm`, `jiff`, `utoipa`, `utoipa-axum`, `validator` or
  `async-trait` (the `avif` feature still builds AVIF copies). Behaviour, error codes, the OpenAPI document and the
  schema are unchanged.
- Kernel `http::StreamedDownload` can also answer a byte range: `range` (`206` with `Content-Range`),
  `range_not_satisfiable` (`416` with `Content-Range: bytes */size`) and `accept_ranges`; show the file in the
  browser with `inline`; answer `HEAD` without reading the content with `headers_only`; and `not_modified` now
  carries `etag` and `cache_control`.
