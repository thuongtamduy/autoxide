//! The kernel's database layer for modules: records, typed columns, queries
//! and writes, without any database library type in a module's code. When the library under it moves to a
//! new major version, only the kernel changes.
//!
//! ```ignore
//! use autoxide_kernel::db::{Queries as _, Record, TenantKey};
//!
//! #[derive(Record, Clone, Debug)]
//! #[record(table = "notes_note", scope = tenant)]
//! pub(crate) struct Note {
//!     #[record(primary_key)]
//!     pub id: Uuid,
//!     pub tenant_id: TenantKey,
//!     pub title: String,
//! }
//!
//! let db = tenant.db();
//! let note = db.read().find::<Note>().filter(Note::ID.eq(id)).one().await?;
//! let tx = db.begin_write().await?;
//! tx.update::<Note>().set(Note::TITLE, title).filter(Note::ID.eq(id)).exec().await?;
//! tx.commit().await?;
//! ```
//!
//! Rules the layer enforces:
//!
//! - **The handle decides the tenant.** `tenant.db()` filters every tenant record by the tenant, on reads,
//!   writes, joins and subqueries; an insert of a row of another tenant is refused; `ON CONFLICT DO UPDATE`
//!   never touches a row of another tenant. The control-plane handle (`StartContext::kernel::<ControlPlane>()`) does
//!   not compile with tenant records; sweeping every tenant is `control_plane.sweep_all_tenants(&REASON)?`, under a
//!   reason the module declares in `Manifest::cross_tenant`.
//! - **A module only touches its own tables** (architecture rule 1): `#[derive(Record)]` refuses, at compile
//!   time, a table not named `<module>_…`. Two modules whose names would share a prefix (`notes`, `notes_extra`)
//!   cannot be registered together, so the prefix is unambiguous.
//! - **Every record is checked at startup** against the live schema of the control database (table, columns,
//!   nullability, `tenant_id` against the scope; a global record only on a table the module lists in
//!   `control_plane_tables`); `cargo xtask check` makes sure every derived record is declared in
//!   `Manifest::records`. Placements built by the same migrations are not checked again.
//! - **Both databases behave the same**: row locks, bounded `adjust`, integer aggregates, `LIKE` escaping.
//!
//! The record must declare its scope and, for a tenant record, a `tenant_id: TenantKey` field:
//!
//! ```compile_fail
//! # use autoxide_kernel::db::Record;
//! #[derive(Record)]
//! #[record(table = "kernel_doc_note")]
//! struct Note { id: uuid::Uuid }
//! ```
//!
//! ```compile_fail
//! # use autoxide_kernel::db::{Record, TenantKey};
//! #[derive(Record)]
//! #[record(table = "kernel_doc_note", scope = global)]
//! struct Note { id: uuid::Uuid, tenant_id: TenantKey }
//! ```
//!
//! ```compile_fail
//! # use autoxide_kernel::db::Record;
//! #[derive(Record)]
//! #[record(table = "kernel_doc_note", scope = tenant)]
//! struct Note { id: uuid::Uuid, tenant_id: uuid::Uuid }
//! ```
//!
//! ```compile_fail
//! # use autoxide_kernel::db::{Record, TenantKey};
//! #[derive(Record)]
//! #[record(table = "notes_note", scope = tenant)]
//! struct Note { id: uuid::Uuid, tenant_id: TenantKey }
//! ```
//!
//! ```compile_fail
//! # use autoxide_kernel::db::{Record, TenantKey};
//! #[derive(Record)]
//! #[record(table = "kernel_doc_note", scope = tenant)]
//! struct Note { id: uuid::Uuid, r#tenant_id: TenantKey }
//! ```
//!
//! ```compile_fail
//! # use autoxide_kernel::db::Record;
//! struct TenantKey(uuid::Uuid);
//! #[derive(Record)]
//! #[record(table = "kernel_doc_note", scope = tenant)]
//! struct Note { id: uuid::Uuid, tenant_id: TenantKey }
//! ```
//!
//! Controls — each differs from one case above by one token, and compiles:
//!
//! ```
//! # use autoxide_kernel::db::{Record, TenantKey};
//! #[derive(Record)]
//! #[record(table = "kernel_doc_note", scope = global)]
//! struct Plain { id: uuid::Uuid }
//! #[derive(Record)]
//! #[record(table = "kernel_doc_note", scope = tenant)]
//! struct Note { id: uuid::Uuid, tenant_id: TenantKey }
//! #[derive(Record)]
//! #[record(table = "kernel_doc_entry", scope = tenant)]
//! struct Entry { id: uuid::Uuid, tenant_id: TenantKey }
//! ```
//!
//! A nullable `id` column (`Option<Uuid>`: a column added to an old table, which SQLite cannot make NOT NULL) has
//! no [`HasId`], so `page` does not take it; such a list pages with `page_keyed` / `page_by_keyed`:
//!
//! ```compile_fail,E0277
//! # use autoxide_kernel::db::{HasId, Record, TenantKey};
//! #[derive(Record)]
//! #[record(table = "kernel_doc_note", scope = tenant)]
//! struct Note { id: Option<uuid::Uuid>, tenant_id: TenantKey }
//! fn needs_id<R: HasId>() {}
//! needs_id::<Note>();
//! ```
//!
//! Control (the column is `Uuid`, it compiles; the nullable one pages with `page_keyed`):
//!
//! ```no_run
//! # use autoxide_kernel::db::{HasId, Queries as _, Record, TenantKey, TenantRead};
//! # use autoxide_kernel::pagination::PageRequest;
//! #[derive(Record)]
//! #[record(table = "kernel_doc_note", scope = tenant)]
//! struct Note { id: uuid::Uuid, tenant_id: TenantKey }
//! #[derive(Record)]
//! #[record(table = "kernel_doc_old", scope = tenant)]
//! struct Old { id: Option<uuid::Uuid>, tenant_id: TenantKey }
//! fn needs_id<R: HasId>() {}
//! needs_id::<Note>();
//! async fn list(read: &TenantRead<'_>, page: &PageRequest) {
//!     let _ = read.find::<Old>().page_keyed(Old::ID, |row| row.id.unwrap_or_default(), page).await;
//! }
//! ```
//!
//! The library types stay inside the kernel. Kernel functions that write alongside a module take
//! `&impl Executor`, which every handle is.

mod batched;
pub(crate) mod bounded;
mod check;
mod grouped;
mod guard;
mod handle;
mod newest;
mod order;
mod page;
mod query;
mod record;
mod split;
pub(crate) mod sql;
mod text;
pub mod trash;
pub(crate) mod value;
mod write;

/// `#[derive(Record)]`: see [`Record`].
pub use autoxide_macros::Record;
pub(crate) use batched::delete_in_batches;
pub use check::RecordInfo;
pub(crate) use check::control_plane_prefix_problem;
pub(crate) use check::problems as record_problems;
pub(crate) use check::register_control_plane;
pub use grouped::Having;
pub(crate) use guard::{register_live_tenant_tables, register_tenant_tables};
pub(crate) use handle::AllTenantsSnapshot;
#[doc(hidden)]
pub use handle::Connection;
#[cfg(feature = "host")]
pub(crate) use handle::backend_of;
pub use handle::{
    AcceptedBy, Access, AllTenants, AllTenantsTx, ControlPlane, ControlPlaneOnly, EveryTenant,
    Executor, GlobalRead, GlobalTx, Handle, InTenant, MigrationDb, TenantDb, TenantLatest,
    TenantRead, TenantTx, Tx,
};
pub(crate) use handle::{Raw, Via};
pub(crate) use newest::BINDS_PER_STATEMENT;
pub use query::{Find, HasId, Queries, Sub};
pub use record::{
    Agg, Col, Cond, Expr, Global, Record, Selection, Tenant, count, count_distinct, max, min, sum,
};
pub(crate) use record::{texts_in, uuids_in};
pub(crate) use sql::SqlQueries;
pub(crate) use text::rare_matches;
pub use trash::SoftDelete;
pub use value::{DbValue, Row, TenantKey, Text, Value};
pub use write::{Bounds, Delete, Insert, Update, is_unique_violation};
