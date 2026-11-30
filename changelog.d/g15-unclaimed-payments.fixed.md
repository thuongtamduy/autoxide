- Modules `plans` and `bookings`: a payment they do not count (a voided or already paid billing period, a short
  payment, a booking already paid by another payment, no longer there, or paid in another currency) is refunded
  through the ledger instead of being silently ignored; when the partner cannot refund it, the ledger opens a
  `refund_failed` reconciliation item. `plans` now recognises the payment that paid a period by the ledger payment
  id, not by the partner's reference.
- Module `plans`: voiding a billing period cancels its pending payments, so money that still arrives is caught as a
  late payment and refunded.
