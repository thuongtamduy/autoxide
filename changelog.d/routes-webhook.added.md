- Rust API for modules: `Routes::webhook::<T>(Webhook::new(…).header(…))` declares a request the module sends out
  (body type `T` with `#[derive(Schema)]`); it appears in the OpenAPI document's `webhooks` section.
