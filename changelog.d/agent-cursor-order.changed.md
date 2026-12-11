- Pagination: a `next_cursor` remembers the `order` of the page that issued it (the list's `sort` was already part of
  it). Sending it with another `order` now answers `422` (`validation_failed`, `errors[].code` `order_mismatch` on
  `cursor`) instead of silently continuing from a different place. A bare UUID is no longer accepted as a `cursor`:
  pass the `next_cursor` unchanged. Rust: `pagination::text_key_cursor` takes the `Order` as a third argument;
  `unstable::pagination::id_cursor` builds the cursor of a list sorted by ID.
