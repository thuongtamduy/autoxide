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
- Module `shipping`: the tracking poll only picks shipments of carriers that send no webhooks, oldest first;
  more than 200 moving shipments of a webhook carrier used to fill every slot, so shipments of a polled
  carrier were never polled. The two schedules that look for due shipments use a new index instead of
  reading the whole table.
- Module `shipping`: carrier webhooks as received (body and headers, which may hold the recipient's name,
  phone and address) are deleted 30 days after they were processed (schedule
  `shipping.cleanup_webhook_inbox`, also while the module is off); they used to be kept forever. The module
  declares this retention period.
- Module `shipping`: importing the same COD statement twice at the same moment answers the statement of the
  first import instead of `db.unique_violation`; a statement reference longer than 100 characters is refused
  (422) instead of being cut, which made importing it again fail.
- Module `shipping`: splitting a shipment takes the weight of the items moved out of the original parcels and
  shares the declared value between the two shipments by item count (the total stays the same); the original
  kept the full weight and both shipments declared the full value, so the carrier charged and insured the
  moved items twice.
- Module `shipping`: finding a parcel by the carrier's tracking number (every webhook update that is not a
  shipment's own number) uses a new index instead of reading every parcel of the tenant (300 000 parcels on
  PostgreSQL: 19 ms → 0.06 ms).
- Module `shipping`: a COD statement read from a carrier's API is checked like a CSV (every line needs a
  tracking number and amounts of 0 or more); the statement reference is trimmed before it is checked and
  stored.
