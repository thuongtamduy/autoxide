- Modules `plans` and `bookings`: a payment they do not count (a voided or already paid billing period, a booking
  already paid by another payment, no longer there, without deposit, or paid in another currency) is refunded through
  the ledger instead of being silently ignored, never above what is left of it; when the partner cannot refund it,
  the ledger opens a `refund_failed` reconciliation item. A short payment for a billing period (accepted by
  reconciliation), or a gateway payment for a period paid by hand, is not refunded automatically: it comes back as a
  `late_payment` item to record or refund.
  `plans` now recognises the payment that paid a period by the ledger payment id, not by the partner's reference
  (periods paid before keep the old check).
- Module `plans`: voiding a billing period cancels its pending payments, so money that still arrives is caught as a
  late payment and refunded.
- Module `ledger`: a refund the partner did not answer (409, 429, server error) is sent again by the new
  `ledger.retry_refunds` schedule every minute, for every caller; after 6 hours it fails and opens a `refund_failed`
  item. A refund in the wrong currency no longer opens a `refund_failed` item.
