- Module `invoices`: two concurrent changes to the same draft (`PATCH /api/v1/invoices/documents/{id}`) no
  longer overwrite each other's lines; the request that loses the race answers `412 precondition_failed`.
  `GET` and `PATCH` of a document now return an `ETag`, and `PATCH` accepts an optional `If-Match`.
- Modules `bookings` and `plans`: a late payment they count (a deposit that confirms the booking, a payment
  that pays the billing period) now closes the ledger's `late_payment` reconciliation item as `kept`, as
  `orders` already did, so nobody refunds money that is in use.
- Module `ledger`, sandbox simulation: of two simulated results sent at the same time for one payment, the
  one that loses now answers `409 ledger.payment_already_simulated` instead of `200`; the answer reads the
  final payment from the primary database; `outcome: failed` with an `amount` is rejected (`422`, field
  `amount`) instead of silently ignoring the amount.
