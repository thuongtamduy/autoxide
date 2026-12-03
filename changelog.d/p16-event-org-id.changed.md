- Events about data of one organization unit now state that unit as `org_id` (at the top of the payload,
  or in `after` / `before`), so automation rules of a child unit run on them. Added to the events of
  `notes`, `menus`, `media`, `forms`, `invoices`, `ledger` (`payment_refunded`), `bookings`, `conversations`,
  `customers`, `support`, `content`, `promotions`, `orders` (`payment_recorded`, `fulfillment_delivered`,
  `line_serials_recorded`), `catalog` (variants, collection items, imports / exports, downloads),
  `organizations` (the unit's own id), `inventory` (reservations and pre-order allocation: the selling unit;
  transfers: the source when shipped, the destination when received), `shipping` (cash-on-delivery
  discrepancies: the shipment's unit) and `auth` (API keys). `promotions.participation_reviewed` names the
  seller's unit as `org_id` and the promotion's unit as `promotion_org_id`; promotion events carry `org_id`
  next to `promotion` in `after`.
  `bookings.schedule_replaced` now carries `{"org_id", "ranges"}` instead of a bare array of ranges.
- Module authors: `EventInfo::about_unit()` declares that an event is about one unit; `Outbox::record`
  refuses such an event whose payload states no `org_id` (a UUID, or `null` for a record of no unit).
  `EventInfo::about_tenant()` declares a tenant-wide event. Every event of a module with an `org_id`
  column must declare one of the two (checked by the test suite of the `autoxide` crate).
