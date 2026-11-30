- **Breaking:** the modules `catalog`, `inventory`, `promotions`, `shipping`, `orders`, `customers`, `tax`,
  `ledger` and `invoices` are now **experimental**, so they no longer run unless `AUTOXIDE_MODULES` names them
  (`official`, the default, does not include them). If you use any of them, add them before you update; the line
  that keeps everything that ran before is `AUTOXIDE_MODULES=official,tax,ledger,invoices,catalog,inventory,shipping,promotions,orders,customers`, plus the experimental modules you already named.
  `compose.yml`, `compose.quickstart.yml` and `autoxide demo` already use it. If you forget, nothing is lost:
  `autoxide serve` refuses to start and prints the line to add. See docs/MODULES.md.
- **Breaking:** `autoxide serve` no longer starts when the database holds rows of a module that is not selected
  (before, it only logged a warning), and `autoxide doctor` reports `modules_turned_off` as failed. To keep such a
  module off on purpose, name it with a minus, e.g. `AUTOXIDE_MODULES=official,-newsletter`.
- **Breaking:** `POST /api/v1/plans/billing-periods/{id}/pay` answers `503 plans.invoicing_unavailable` when the
  `ledger` module is off; the code `plans.payments_unavailable` is gone. Clients that matched the old code must
  match the new one.
