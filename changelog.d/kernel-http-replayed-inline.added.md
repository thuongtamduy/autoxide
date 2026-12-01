- Kernel HTTP layer: `http::Replayed<T>` marks a response `Idempotent-Replayed: true` when a write safe to retry found
  its earlier result (`Replayed::from(submitted)` takes the flag from a `reference::Submitted`), the same header the
  kernel's idempotency layer sends; `Download::inline()` serves a file to show in the browser (`Content-Disposition:
  inline`), such as a PDF to print.
