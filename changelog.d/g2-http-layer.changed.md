- Kernel and test kit: stable signatures of the HTTP layer no longer name `utoipa`, `axum` or `http` types.
  `http::build` and `Modules::routes` take and return `http::Routes`; `Api::openapi`, `TestApp::openapi`,
  `record_response` and `module_openapi` use the new `http::OpenApiDocument` (serialize it to read the JSON, or
  use `paths` / `has_path`); `Routes::openapi()` returns the description of one set of routes. Generic bounds
  (`Tool::new`, `McpResource::schema`, `schema_document`, `ClientSection::new`, `Routes::webhook`) ask for the
  kernel trait `http::Schema`, which every `#[derive(Schema)]` type has. `TENANT_HEADER` and
  `REQUEST_ID_HEADER` are `&str`; `HttpConfig::client_ip_header` is a lowercase `String`;
  `ProviderRequest::headers` is `http::Headers`. `BodyLimit::new` / `Deprecation::new` (taking the `http` crate's
  `Method`) are gone: use `BodyLimit::post` / `put` / `patch` and `Deprecation::get` / `post` / … .
  `tenancy::ensure_writable`, `allowed_while_read_only()`, `AllowedWhileReadOnly`, `TenantHint::from_headers`,
  `version::if_none_match` (use `none_match` with `Headers`) and `telemetry::remote_context` / `inject` (use
  `propagate`) are no longer public. `autoxide_host::metrics::routes` returns `Routes`; `metrics::router` serves
  `/metrics` on its own port.
