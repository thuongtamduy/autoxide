- Module `inventory`: two shipments taking units from the same lots at the same time (FEFO) no longer fail
  with `inventory.lot_unavailable` on Postgres while another lot still has stock; the lots are locked before
  they are picked.
- Module `inventory`: an adjustment that names a `lot_code` for a variant that is not lot-tracked no longer
  creates a lot (the daily expiry job used to write the sold units off a second time).
- Module `inventory`: a supplier return with two lines of the same variant at two costs keeps each line's
  cost; the total used to take the cost of the last line for both.
- Module `inventory`: the daily lot expiry job reads every expired lot page by page, so lots it cannot write
  off no longer block the lots of every other tenant.
- Module `orders`: an online order whose total is zero (free gift, 100% code, pickup) is confirmed and paid
  at once instead of waiting for a zero payment and being cancelled.
- Module `orders`: a payment that arrives short of its amount no longer confirms the order as `paid`; it is
  left to the ledger's reconciliation queue (`report_unclaimed`, reason `underpaid`).
- Module `orders`: editing a cart that was just turned into an order (or merged) in another tab returns
  `orders.cart_closed` instead of reopening the cart.
- Module `orders`: a POS sale with two lines of the same variant is refused (422 on `lines[i].variant_id`);
  the second line used to lose its tax.
- Module `orders`: units cancelled on a preorder line can no longer be returned (and refunded) again.
- Module `orders`: the jobs that complete delivered orders and cancel unaccepted ones page through every
  order, so orders not yet due (a longer return window, a completion hold, acceptance turned off) no longer
  block every other order; the sweeping jobs get indexes that do not start with `tenant_id`.
- Module `promotions`: a `gift_choice` promotion with a minimum order is checked against the legal limit
  for gift value (gift price × quantity over the minimum order) when it is activated.
- Module `promotions`: buyer keys (`Cart.buyer_keys`) are at most 64 characters, so the per-buyer flash sale
  counter fits its column on Postgres (it used to fail there and pass on SQLite).
- Module `promotions`: generated codes use every character of the alphabet evenly; `2`, `3` and `Z` never
  appeared before.
- Module `orders`: merging a guest cart that was already ordered no longer copies its lines into the buyer's
  cart; merging into a cart ordered meanwhile returns `orders.cart_closed`.
- Module `orders`: cancelling part of a preorder line and returning the rest refund exactly the line's amount
  (both use one rounding rule), and a seller-fault return of everything delivered refunds the whole shipping
  fee even when part of the order was cancelled.
- Module `orders`: the revenue entry of an order posts excise tax (TTĐB) to `tax.excise_payable` and only VAT to
  `tax.vat_output` (they used to be summed into `tax.vat_output`), like the documents of `invoices`.
- Module `orders`: an invoice correction refused because the original is still being sent to the tax authority
  (`invoices.correction_pending`) is retried instead of being dropped; a correction that cannot be made
  (`invoices.not_correctable`, `invoices.adjustment_exceeds_original`) is logged as an error and counted in
  `orders_invoice_adjustment_refused_total`.
