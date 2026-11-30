- **Breaking (module API):** `autoxide_organizations::api::OpeningRange` now holds
  `autoxide_kernel::time::TimeOfDay` for `opens` and `closes` (was `jiff::civil::Time`). Read the hour and minute
  with `hour()` / `minute()`, or build one with `TimeOfDay::parse_hm("08:00")`.
