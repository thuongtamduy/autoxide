- Module `media` moved to the kernel's layers (manifest, `db` records, `#[endpoint]` routes, kernel `Validate`,
  `time::Duration`); it no longer depends on `axum`, `sea-orm`, `jiff`, `utoipa`, `utoipa-axum`, `validator` or
  `async-trait` (the `avif` feature still builds AVIF copies). Behaviour, error codes, the OpenAPI document and the
  schema are unchanged.
- Kernel `http`: `Headers` is now also a handler argument (`headers: Headers`), with `Headers::value` (tells an
  absent header from one that is not text, `NotText`) and `Headers::if_none_match`; `RequestBody` (a raw upload read as a stream, with the reason
  a read stopped: `BodyFailure`), `Reply` (a hand-built response with its own status, headers and streamed body, for
  `304`, `206` and `Range`); kernel `response::CreatedOrOk<T>` (`201` the first time, `200` when repeated).
