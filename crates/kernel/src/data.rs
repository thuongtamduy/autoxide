//! Database access: read / write connections, migrations, pagination, row locks, references, versions
//! (ETag), accent-insensitive search, data transfer.
//!
//! Step 33+ adds `tenancy` here; step 36 adds `numbering` (gap-free sequential numbering).

// Hạng nội bộ: công khai chỉ khi bật feature `host` (xem `lib.rs`, `host.rs`).
#[cfg_attr(not(feature = "host"), allow(unreachable_pub, dead_code))]
pub mod backup;
pub(crate) mod busy;
pub mod database;
pub mod db;
pub mod migration;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod numbering;
pub mod pagination;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod reference;
// Công khai chỉ khi bật feature `testing` (xem `lib.rs`).
#[cfg_attr(not(feature = "testing"), allow(unreachable_pub, dead_code))]
pub mod rows;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod search;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod sync;
pub mod tenancy;
#[cfg_attr(not(feature = "host"), allow(unreachable_pub, dead_code))]
pub mod transfer;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod upload;
pub mod version;
