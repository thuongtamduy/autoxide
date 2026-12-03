- Kernel (breaking for Rust code outside this repository): `autoxide_kernel::backup`, `autoxide_kernel::transfer`,
  `migration::{RollbackPlan, RollbackStep, LostData, DryRunLimits, pending_error}` and the methods
  `Migrator::rollback_plan` / `rollback` leave the stable public paths; the last two become the functions
  `rollback_plan(&migrator, …)` / `rollback(&migrator, …)`. They are the kernel's internal tier (`autoxide_kernel::host::…`, Cargo
  feature `host`, turned on only by `autoxide-host`) and are not part of the contract; the `autoxide` binary reaches
  them as `autoxide_host::{backup, transfer, migration}`. Modules never used them; `cargo xtask check` and
  `cargo autoxide check` now refuse `autoxide_kernel::host` outside `autoxide-host` (rule `host-tier`).
