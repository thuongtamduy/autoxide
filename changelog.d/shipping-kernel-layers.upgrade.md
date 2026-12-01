- **Breaking (module API):** `ShippingCarrier::parse_webhook` in `autoxide_shipping::api` now takes
  `&autoxide_kernel::http::Headers` instead of `&axum::http::HeaderMap`. A carrier connector reads a header with
  `headers.get("x-signature")` (names compared case-insensitively; a value that is not visible ASCII reads as
  absent), and builds headers in a test with `Headers::from_pairs([("x-signature", "…")])`.
