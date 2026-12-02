- Test kit (breaking): `TestResponse::status()` and `TestResponse::headers()` (types of the `http` crate) and
  `TestRequest::body(Body)` are gone. Use `status_code()` (`autoxide_testkit::http::StatusCode`), `header(name)`,
  `header_all(name)` and `has_header(name)` (names as strings), and `bytes(…)` / `chunks(…)` for a request body.
  `McpClientError::status` is now an `autoxide_testkit::http::StatusCode`.
