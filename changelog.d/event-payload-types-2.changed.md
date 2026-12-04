- Every event of the experimental modules `orders`, `automations` and `newsletter` now declares a payload schema
  (`docs/events.json`); the JSON on the wire is unchanged.
- Event payloads that had two shapes now have one: `ledger.payment_created` always states `provider_ref` and
  `ledger.exception_resolved` always states `resolved_by` (both `null` when there is no value);
  `invoices.document_rejected.reason` is always a string; `promotions.promotion_started` always states `from` and `to`.
