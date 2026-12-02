//! The table `bookmarks_bookmark`, as a record of the kernel's `db` layer. Private to the module.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// A bookmark. `#[derive(Record)]` generates the column constants (`Bookmark::ID`,
/// `Bookmark::OWNER_ID`…) that queries filter and sort on, so a typo in a column name is a compile
/// error, not an SQL error at run time.
// `scope = tenant`: the handle `tenant.db()` adds `tenant_id = <the caller's tenant>` to EVERY
// query on this table and refuses to insert a row of another tenant — no query can forget it.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "bookmarks_bookmark", scope = tenant)]
pub(crate) struct Bookmark {
    // UUIDv7, made in the application: never an auto-increment id.
    #[record(primary_key)]
    pub id: Uuid,
    /// The tenant (customer) the bookmark belongs to.
    pub tenant_id: TenantKey,
    /// The user. Only the id: no foreign key into the tables of the `auth` module.
    pub owner_id: Uuid,
    pub url: String,
    pub title: String,
    pub created_at: Timestamp,
}
