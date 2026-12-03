- Module `tax`: pack `vn` rules `tax_date.time_zone` and `einvoice.cancel_after_submission` cite Decree
  254/2026/ND-CP Article 9 and Circular 91/2026/TT-BTC Article 10 from 2026-07-01 (the rows citing Decrees
  123/2020/ND-CP and 70/2025/ND-CP end on 2026-06-30); the behaviour is unchanged. Rust contract:
  `TaxQuoteRequest::for_business()` is replaced by `buyer(BuyerKind)`.
- Module `orders`: checkout validates `invoice_request` (tax code, name, `kind`) before comparing the quote, and
  rejects a malformed one; the idempotency fingerprint of a checkout includes it.
