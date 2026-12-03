- `catalog.create_product` / `catalog.update_product` (and REST) refuse a `tax_category` the tax engine does not know,
  instead of storing it until the product goes on sale. `catalog.list_products` (`readiness`) and `audit.list_entries`
  (`module`, `subject`) report an unknown filter value instead of returning an empty list.
