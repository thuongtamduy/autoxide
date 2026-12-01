- Kernel `db` layer: `Find::left_join` (the tenant filter of the joined record goes into `ON`, so a row without a match
  stays and another tenant's row never matches), joined columns in `select` (`S::COL.joined()` / `S::COL.left_joined()`),
  `Find::with((…))` to read whole rows plus extra columns, `Col::ends_with_verbatim`, verbatim text matches on nullable
  text columns, and `select` lists of up to 12 items.
