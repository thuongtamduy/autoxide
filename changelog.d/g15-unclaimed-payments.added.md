- Module `ledger`: `Ledger::cancel_payments` (pending payments of a source become `failed`),
  `Ledger::report_unclaimed` (opens a `late_payment` item for money a source received but cannot use),
  `Ledger::refund_by_reference`, and
  `autoxide_ledger::api::refund_unclaimed`, the one way a source module refunds a payment it does not count. Payments
  now carry `received`, the amount the partner actually collected.
- Kernel: `autoxide_kernel::unstable::payment::refund_already_sent`, and the error groups of `PaymentGateway::refund`
  are documented (final refusal, already sent, passing).
