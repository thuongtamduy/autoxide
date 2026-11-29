- Kernel, for connector authors: `http::Headers` carries a webhook's headers as plain text, and the payment traits
  `PaymentGateway` and `BankFeed` gain `verify_signed(tenant, &Headers, body)`. Implement that one; the old
  `verify_webhook(&axum::http::HeaderMap)` still works and, by default, calls `verify_signed`, so existing connectors
  keep working unchanged. Modules `sepay` and `momo` now use only the kernel's layers and no longer depend on `axum`,
  `jiff` or `async-trait`.
