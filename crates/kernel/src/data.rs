//! Database access: read / write connections, migrations, pagination, row locks, references, versions
//! (ETag), accent-insensitive search, data transfer.

// Hạng nội bộ: công khai chỉ khi bật feature `host` (xem `lib.rs`, `host.rs`).
#[cfg_attr(not(feature = "host"), allow(unreachable_pub, dead_code))]
pub mod backup;
pub(crate) mod busy;
pub mod database;
pub mod db;
pub(crate) mod helper_rows;
pub mod migration;
pub mod pagination;
// Hạng thử nghiệm: `unstable::version`.
pub(crate) mod precondition;
pub(crate) mod rows;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod search;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod sync;
pub mod tenancy;
pub(crate) mod tool_version;
#[cfg_attr(not(feature = "host"), allow(unreachable_pub, dead_code))]
pub mod transfer;
pub mod version;
