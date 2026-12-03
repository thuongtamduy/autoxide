- Module `orders`: checkout refuses pre-orders paid online when the store's advance terms
  (`orders.preorder_advance`) hold amounts in another currency than the order, with 422
  `orders.advance_currency_mismatch`, instead of reading those amounts as the order's currency. The
  check runs before stock is held; the cart shows no advance plan and a warning is logged for the
  operator. A `retention_max` in another currency than an existing plan keeps nothing (full refund).
- Module `orders`: a POS shift takes the store's currency (setting `organizations.currency`, VND when not
  set) instead of the currency of `opening_cash`; opening cash in another currency is refused with 422
  `orders.shift_currency_mismatch`. A store whose `organizations.currency` differs from the currency of
  its catalog prices must align them to sell at the counter.
- Module `inventory`: a receipt against a purchase order whose unit costs are in another currency than
  the order is refused with 422 `inventory.purchase_order_currency_mismatch`; purchase orders, receipts
  and supplier returns in another currency than the supplier are refused with 422
  `inventory.supplier_currency_mismatch` (the supplier's payable is kept in its own currency), and a
  supplier with documents can no longer change its currency (409 `inventory.supplier_currency_locked`).
- Module `promotions`: the legal discount limit check computes the discount share of very large prices
  without saturating, so a program above the limit can no longer pass it.
