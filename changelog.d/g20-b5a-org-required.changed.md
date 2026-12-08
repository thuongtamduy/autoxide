- Module `bookings`: creating a service or a resource without `org_id` while you work in several units now answers
  the shared code `org_required` instead of `bookings.org_required`, and a caller without the permission gets
  `permission_denied` before the unit is chosen.
