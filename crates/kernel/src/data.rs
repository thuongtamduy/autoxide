//! Database access: read / write connections, migrations, pagination, row locks, references, versions
//! (ETag), accent-insensitive search, data transfer.
//!
//! Step 33+ adds `tenancy` here; step 36 adds `numbering` (gap-free sequential numbering).

pub mod backup;
pub(crate) mod busy;
pub mod database;
pub mod db;
pub mod migration;
pub mod numbering;
pub mod pagination;
pub mod reference;
pub mod rows;
pub mod search;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod sync;
pub mod tenancy;
pub mod transfer;
pub mod upload;
pub mod version;
