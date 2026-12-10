//! The trash: one way for every module to delete a row softly, restore it, delete it for good, and purge the trash
//! after a retention period.
//!
//! A table gets a trash with two nullable columns, `deleted_at` and `deleted_by`
//! ([`migration::schema::soft_delete_columns`](crate::migration::schema::soft_delete_columns)), and its record says
//! so:
//!
//! ```ignore
//! #[derive(Record)]
//! #[record(table = "notes_note", scope = tenant, soft_delete)]
//! struct Note { id: Uuid, tenant_id: TenantKey, /* … */ deleted_at: Option<Timestamp>, deleted_by: Option<Uuid> }
//! ```
//!
//! Then, on every handle:
//!
//! - **Reads hide trashed rows.** `find`, `page`, `count`, `exists`, `select`, joins and subqueries see live rows
//!   only. [`Find::only_deleted`](super::Find::only_deleted) reads the trash,
//!   [`Find::with_deleted`](super::Find::with_deleted) reads both (a personal-data export).
//! - **`update` changes live rows only** ([`Update::only_deleted`](super::Update::only_deleted) /
//!   [`with_deleted`](super::Update::with_deleted) to change trashed ones).
//! - **`delete` removes every matching row for good, trashed or not** — erasing a person's data also empties the
//!   trash.
//! - [`Tx::trash`](super::Tx::trash) moves live rows to the trash, [`Tx::restore`](super::Tx::restore) brings
//!   trashed rows back, [`Tx::purge`](super::Tx::purge) deletes trashed rows for good.
//! - [`Trash::purge_job`] empties the trash of rows trashed longer than `AUTOXIDE_TRASH_RETENTION_DAYS` (30 by
//!   default), calling the module's own [`Purge`] in the tenant of each row.
//!
//! A unique index of such a table covers live rows only (`Index::unique(…).live_only()`): a trashed row does not hold
//! its name; restoring it while a live row took the name is a unique violation the module reports.
//!
//! The derive refuses a record that declares `soft_delete` without both columns, or has a `deleted_at` field without
//! `soft_delete`:
//!
//! ```compile_fail
//! # use autoxide_kernel::db::{Record, TenantKey};
//! #[derive(Record)]
//! #[record(table = "kernel_doc_note", scope = tenant, soft_delete)]
//! struct Note { id: uuid::Uuid, tenant_id: TenantKey, deleted_at: Option<autoxide_kernel::time::Timestamp> }
//! ```
//!
//! ```compile_fail
//! # use autoxide_kernel::db::{Record, TenantKey};
//! #[derive(Record)]
//! #[record(table = "kernel_doc_note", scope = tenant)]
//! struct Note {
//!     id: uuid::Uuid, tenant_id: TenantKey,
//!     deleted_at: Option<autoxide_kernel::time::Timestamp>, deleted_by: Option<uuid::Uuid>,
//! }
//! ```
//!
//! ```compile_fail
//! # use autoxide_kernel::db::{Record, TenantKey};
//! #[derive(Record)]
//! #[record(table = "kernel_doc_note", scope = tenant, soft_delete)]
//! struct Note { id: uuid::Uuid, tenant_id: TenantKey, deleted_at: Option<String>, deleted_by: Option<uuid::Uuid> }
//! ```
//!
//! Reading the trash of a record without one does not compile:
//!
//! ```compile_fail,E0277
//! # use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantRead};
//! #[derive(Record)]
//! #[record(table = "kernel_doc_note", scope = tenant)]
//! struct Note { id: uuid::Uuid, tenant_id: TenantKey }
//! fn trash(read: &TenantRead<'_>) { let _ = read.find::<Note>().only_deleted(); }
//! ```
//!
//! Control (one token differs from each, it compiles):
//!
//! ```no_run
//! # use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantRead};
//! #[derive(Record)]
//! #[record(table = "kernel_doc_note", scope = tenant, soft_delete)]
//! struct Note {
//!     id: uuid::Uuid, tenant_id: TenantKey,
//!     deleted_at: Option<autoxide_kernel::time::Timestamp>, deleted_by: Option<uuid::Uuid>,
//! }
//! fn trash(read: &TenantRead<'_>) { let _ = read.find::<Note>().only_deleted(); }
//! ```

mod purge;

pub(crate) use purge::{DEFAULT_RETENTION_DAYS, read_retention};
pub use purge::{Purge, Trash};

use sea_orm::sea_query::{self, ExprTrait as _};

use super::record::{Record, qualified};
use crate::time::Timestamp;

/// A record of a table with a trash (`#[record(…, soft_delete)]`). Written only by the derive.
pub trait SoftDelete: Record + crate::__private::SoftDeleteSeal {}

/// When the row went to the trash; `NULL` while it is live.
pub(crate) const DELETED_AT: &str = "deleted_at";
/// Who put the row in the trash (a user id; `NULL` for the system).
pub(crate) const DELETED_BY: &str = "deleted_by";

/// Which rows of a table with a trash a query sees.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shown {
    /// Live rows only (the default).
    Live,
    /// Live and trashed rows.
    All,
    /// Trashed rows only.
    Trashed,
}

/// The condition that keeps the rows `shown` of `R`; `None` when every row is kept (or `R` has no trash).
pub(crate) fn condition<R: Record>(shown: Shown) -> Option<sea_query::Expr> {
    if !R::SOFT_DELETE {
        return None;
    }
    match shown {
        Shown::Live => Some(qualified::<R>(DELETED_AT).is_null()),
        Shown::Trashed => Some(qualified::<R>(DELETED_AT).is_not_null()),
        Shown::All => None,
    }
}

/// What a trash list shows about a trashed row, next to the row itself: when and by whom it was trashed, and when the
/// purge job deletes it for good.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
#[non_exhaustive]
pub struct Trashed {
    /// When the record went to the trash.
    pub deleted_at: Timestamp,
    /// Who put it there; `null` for the system.
    pub deleted_by: Option<uuid::Uuid>,
    /// From when the daily purge deletes it for good (`AUTOXIDE_TRASH_RETENTION_DAYS` after `deleted_at`).
    pub purge_after: Timestamp,
}
