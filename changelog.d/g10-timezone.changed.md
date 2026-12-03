- Modules `support` and `conversations`: working hours, holidays and call-back hours follow the unit's IANA time zone
  (the setting `organizations.timezone`, inherited down the tree, UTC when unset), like `bookings`, `orders` and the
  other modules. `utc_offset_minutes` is gone from the support policy and from the voice line, so daylight saving time
  is handled. The support policy response shows the zone it uses as `timezone` (read-only).
