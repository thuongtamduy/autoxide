- Module `shipping`: a COD statement line whose carrier fee is larger than the amount collected (or a fee
  for a shipment without COD) is now posted as a balanced entry, the extra fee owed to the carrier; it
  used to be refused by the ledger and the settlement job failed forever.
- Module `shipping`: a statement that lists a shipment before it is delivered opens a `not_delivered`
  discrepancy but no longer stops the shipment from being marked collected (and owed by the carrier) when
  it is delivered later.
- Module `shipping`: the daily overdue check no longer marks a shipment `mismatch` when a statement settled
  it while the check was running.
- Module `shipping`: an older carrier update (`out_for_delivery`, `in_transit` arriving late) no longer moves
  a shipment back out of `delivery_failed`.
- Module `shipping`: cancelling a shipment while it is being booked cancels the order at the carrier too,
  and a carrier order created after the shipment stopped waiting for it (cancelled, or booking lost) is
  cancelled at the carrier instead of being left behind.
