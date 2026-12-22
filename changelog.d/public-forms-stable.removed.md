- `unstable::antispam::{SpamGuard, Submission, Limits, Checked, Verdict, Claim}` and `unstable::throttle::{Throttle,
  Outcome, address_key}`: use `autoxide_kernel::antispam` and `autoxide_kernel::throttle`.
- `unstable::throttle::{create_table, drop_table}` and `unstable::antispam::{create_table, drop_table}`: use
  `helper_tables` / `drop_helper_tables`. The tables are the same, so a released migration may be rewritten this way.
- `SpamGuard::purge_nonces`: the kernel does it.
- `Manifest::body_limits` and `unstable::http::BodyLimit`: use `Routes::body_limit`.
