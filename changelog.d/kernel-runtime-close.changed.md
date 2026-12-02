- Module `catalog`: `promotions` publishes `dyn SalePriceSource` with `context.provide` and `catalog` reads it late;
  `CatalogExtensions::set_sale_price_source` is removed. `AutomationDirectory::tools` / `templates` return a shared
  snapshot (`Arc<[…]>`) and `tool` returns an `Arc<Tool>`.
