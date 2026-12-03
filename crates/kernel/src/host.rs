//! The internal tier of the kernel: parts only the `autoxide` binary drives, which the kernel itself also runs
//! (the scheduled backup, moving / splitting / exporting tenants), so their code stays here. Reachable from outside
//! the kernel only with the cargo feature `host`, which only `autoxide-host` turns on; the binary reaches them through
//! `autoxide_host::{backup, transfer, migration}`.
//!
//! Nothing here is a contract: it may change in any release, and modules must not use it (`cargo xtask check`, rule
//! `host-tier`). It is not covered by `cargo semver-checks`, which runs with the default features.

// Như `unstable.rs`: mô-đun gốc ở nhóm riêng (`data/`), ở đây chỉ mở đường. Trong kernel vẫn viết `crate::backup::…`.
pub use crate::data::{backup, transfer};

/// Running migrations from the command line: rolling a database back to an earlier release, the "migrations
/// pending" error of the CLI commands.
pub mod migration {
    pub use crate::data::migration::pending::pending_error;
    pub use crate::data::migration::rollback::{
        DryRunLimits, LostData, RollbackPlan, RollbackStep, rollback, rollback_plan,
    };
}
