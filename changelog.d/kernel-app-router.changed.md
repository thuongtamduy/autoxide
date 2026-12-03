- Kernel and test kit (breaking for code outside a module): `autoxide_kernel::http::build(…).router`
  is an opaque `http::AppRouter` instead of `axum::Router`; `http::serve` and `serve_with_limit` take
  it. `autoxide_testkit::http::Client::new`, `McpClient::new` / `legacy` take it and
  `TestApp::router()` returns it, so tests no longer name `axum`. With the `unstable` feature,
  `AppRouter::into_axum` / `from_axum` convert, for a test that adds a layer of its own.
