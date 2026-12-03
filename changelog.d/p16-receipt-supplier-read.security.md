- Module `inventory`: a direct goods receipt or a supplier return that names a supplier needs
  `inventory.purchasing.read` at the supplier's unit, as creating a purchase order does: without the
  permission the request is refused (403), a supplier outside the caller's branch answers
  `inventory.supplier_not_found` (404). Receiving against a purchase order still needs only
  `inventory.receive`.
- Module `inventory`: receiving against a purchase order of another warehouse answers
  `inventory.purchase_order_not_found` (404) instead of revealing its status; a supplier return that names
  `receipt_id` needs a goods receipt of the same warehouse and supplier (`inventory.receipt_not_found`).
