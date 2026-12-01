- Module `orders`: the invoice of an order keeps each line's price mode and carries the shipping fee as a
  tax-inclusive line with the tax the order computed, so an order mixing price modes, or priced without tax with a
  shipping fee, gets an invoice that matches it to the unit (`differs_from_order` is no longer always `true` for
  mixed orders).
