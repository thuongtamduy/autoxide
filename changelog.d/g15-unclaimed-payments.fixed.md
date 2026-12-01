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
  `ledger.retry_refunds` schedule every minute, for every caller. When its result is unclear (the partner may have
  taken it but the answer was lost, or it still cannot be sent after 6 hours) it becomes `unknown`: the amount stays
  reserved and a new `refund_unknown` item asks to check it at the partner instead of inviting a refund by hand; a
  refusal on a resend counts as unclear too. A person settles it with
  `POST /api/v1/ledger/exceptions/{id}/settle-refund` (MCP `ledger.settle_refund`, `ledger.refunds_create`, an AI agent
  waits for approval) when the partner never reports refund results (MoMo). A partner's late result is matched by the
  refund id too; a success reported for a failed refund opens a `refund_conflict` item. The refund's entry is now
  written only after its status is locked and checked. A refund in the wrong currency no longer opens a
  `refund_failed` item.
- Module `momo`: an answer without a readable result code is a passing error, not a refusal; result 1081 (already
  refunded) is treated as an earlier attempt that may have gone through.
