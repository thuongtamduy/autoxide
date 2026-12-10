//! [`Latest`]: reads of the latest committed state without a write transaction.

use sea_orm::DatabaseConnection;

use super::{Access, Connection, ControlPlaneOnly, EveryTenant, Handle, InTenant, Inner, sealed};
#[cfg(doc)]
use super::{AllTenants, ControlPlane, Executor, Read, Snapshot, TenantDb, Tx};

/// Reads that see every change committed so far, without opening a write transaction: for a service that must
/// read what was just written (a row created a moment ago, a status another request just changed) and so cannot
/// use [`Read`], which may go to a read replica that lags behind. Each statement sees the latest committed state
/// at the moment it runs (no snapshot across statements: use [`Snapshot`] for that, or [`Tx`] to read and then
/// write on what was read).
///
/// Opened with `read_latest()` on [`TenantDb`], [`ControlPlane`] or [`AllTenants`]; filters by tenant exactly like
/// [`Read`]. It never takes the write permission nor a write connection: on SQLite it reads on the read pool (same
/// file, WAL — every commit is visible, and an open write transaction does not block it, nor does it block one); on
/// Postgres it reads on the main database (the read pool, or — when the read pool points at a replica — a separate
/// read-only pool on the main database, `autoxide-latest`). Reads only: no `insert` / `update` / `delete`, and a
/// statement that would write (`sql(…).execute()`, a hand-written `UPDATE` through `sql(…).all()`) is refused by
/// the database (every connection it uses is read-only).
///
/// Cost: one round trip per statement, like [`Read`], on both databases. With a Postgres replica, the latest-read
/// pool holds up to the smaller of `AUTOXIDE_DATABASE_READ_CONNECTIONS` and `AUTOXIDE_DATABASE_WRITE_CONNECTIONS`
/// connections to the main database; keep `read_latest()` for reads that must see the latest commit, so most reads
/// still go to the replica.
///
/// ```no_run
/// # use autoxide_kernel::db::{TenantLatest, Queries as _, Record, TenantKey};
/// #[derive(Record)]
/// #[record(table = "kernel_doc_note", scope = tenant)]
/// struct Note { id: uuid::Uuid, tenant_id: TenantKey }
/// fn list(latest: &TenantLatest<'_>) { let _ = latest.find::<Note>(); }
/// ```
///
/// Writing through it does not compile:
///
/// ```compile_fail,E0599
/// # use autoxide_kernel::db::{TenantLatest, Queries as _, Record, TenantKey};
/// #[derive(Record)]
/// #[record(table = "kernel_doc_note", scope = tenant)]
/// struct Note { id: uuid::Uuid, tenant_id: TenantKey }
/// fn add(latest: &TenantLatest<'_>, note: Note) { let _ = latest.insert(note); }
/// ```
///
/// Nor does handing it to a kernel function that writes alongside a module (it is not an
/// [`Executor`]):
///
/// ```compile_fail,E0277
/// # use autoxide_kernel::db::{Executor, TenantLatest};
/// fn joins<E: Executor>(_: &E) {}
/// fn pass(latest: &TenantLatest<'_>) { joins(latest); }
/// ```
pub struct Latest<'a, A> {
    // Kết nối chỉ đọc thấy mọi commit (`Database::fresh_connection`).
    pub(crate) connection: &'a DatabaseConnection,
    // Hàm theo dõi câu SQL (`Database::observe_statements`): cho câu đọc có trần thời gian chạy thẳng trên sqlx.
    pub(crate) observer: Option<&'a crate::database::StatementObserver>,
    pub(crate) access: A,
}

/// Latest-state reads of one tenant.
pub type TenantLatest<'a> = Latest<'a, InTenant>;
/// Latest-state control-plane reads.
pub type GlobalLatest<'a> = Latest<'a, ControlPlaneOnly>;
/// Latest-state reads across every tenant.
pub type AllTenantsLatest<'a> = Latest<'a, EveryTenant>;

impl<A> std::fmt::Debug for Latest<'_, A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Latest").finish_non_exhaustive()
    }
}

impl<A: Access> sealed::Sealed for Latest<'_, A> {}

// Latest chỉ có phần đọc (`Queries`): các hàm ghi chỉ cài cho `Tx`; không cài `ConnectionTrait` (cầu cũ) nên cũng
// không là `Executor`. Câu chạy như của `Read` (cùng đường `Inner::Read`): kết nối chỉ đọc, câu ghi viết tay lọt qua
// (`sql(…).execute()`, `UPDATE … RETURNING` qua `all`) bị chính database từ chối.
impl<A: Access> Handle for Latest<'_, A> {
    type Access = A;
    fn access(&self) -> &A {
        &self.access
    }
    fn connection(&self) -> Connection<'_> {
        Connection(
            Inner::Read(self.connection, self.observer),
            self.access.tenant(),
            self.access.control_plane_rows(),
        )
    }
}
