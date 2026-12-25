//! Database access: read / write connections, migrations, pagination, row locks, references, versions
//! (ETag), accent-insensitive search, data transfer.

// Hạng nội bộ: công khai chỉ khi bật feature `host` (xem `lib.rs`, `host.rs`).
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
pub mod search;
pub mod sync;
pub mod tenancy;
pub(crate) mod tool_version;
pub mod transfer;
pub mod version;
