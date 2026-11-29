- Modules `mail`, `ai` and `webhooks` use only the kernel's layers (module manifest, `db` records, `#[endpoint]`
  routes, kernel responses) and no longer depend on `sea-orm`, `jiff`, `async-trait`, `axum`, `utoipa` or
  `validator`. Behaviour, error codes and the API are unchanged.
