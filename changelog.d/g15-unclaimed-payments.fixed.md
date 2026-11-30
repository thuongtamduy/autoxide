- Modules `plans` and `bookings`: a payment they do not count (a voided or already paid billing period, a booking
  already paid by another payment, no longer there, without deposit, or paid in another currency) is refunded through
  the ledger instead of being silently ignored, never above what is left of it; when the partner cannot refund it,
  the ledger opens a `refund_failed` reconciliation item. A billing period paid short after reconciliation accepted
  the amount is not refunded automatically: its payment comes back as a `late_payment` item to record or refund.
  `plans` now recognises the payment that paid a period by the ledger payment id, not by the partner's reference
  (periods paid before keep the old check).
- Module `plans`: voiding a billing period cancels its pending payments, so money that still arrives is caught as a
  late payment and refunded.
