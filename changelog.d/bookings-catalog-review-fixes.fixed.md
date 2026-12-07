- Module `bookings`: booking without choosing a staff member tries the next one when the first one's class is
  full (`bookings.capacity_full`) or, for a shop booking, outside the caller's units — instead of answering 409 /
  403 while another one is free.
- Module `bookings`: a service whose required room or equipment is turned off has no free times and cannot be
  booked (the inactive resource used to be ignored).
- Module `bookings`: the reminder job reads every booking still due in pages, skipping those already reminded;
  with more than 500 bookings in the next 24 hours some used to never get a reminder.
- Module `catalog`: a product on sale that stops being `ready` (its category gets a prohibited-goods rule or a
  new required attribute, its documents are removed or expire) is taken off sale (`inactive`, event
  `catalog.product_status_changed` by the system): it leaves the website and can no longer be ordered.
- Module `catalog`: a variant that is a component of a bundle cannot be deleted, nor can its product
  (409 `catalog.variant_in_bundle`); remove it from the bundle first.
- Module `catalog`: the struck-through price of a product card is the one of the cheapest variant, not the
  highest of all variants.
