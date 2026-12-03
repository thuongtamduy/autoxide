- Module `orders`: checkout refuses pre-orders when the store's advance terms
  (`orders.preorder_advance`) hold amounts in another currency than the order, with 422
  `orders.advance_currency_mismatch`, instead of reading those amounts as the order's currency; the cart
  then shows no advance plan. The check runs before stock is held.
- Module `orders`: a POS shift takes the store's currency (setting `organizations.currency`, VND when not
  set) instead of the currency of `opening_cash`; opening cash in another currency is refused with 422
  `orders.shift_currency_mismatch`.
- Module `inventory`: a receipt against a purchase order whose unit costs are in another currency than
  the order is refused with 422 `inventory.purchase_order_currency_mismatch`.
- Module `promotions`: the legal discount limit check computes the discount share of very large prices
  without saturating, so a program above the limit can no longer pass it.
