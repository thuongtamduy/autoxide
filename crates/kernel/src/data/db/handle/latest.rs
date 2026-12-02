//! [`Latest`]: reads of the latest committed state without a write transaction.

use sea_orm::{
    AccessMode, ConnectionTrait, DatabaseConnection, DbErr, QueryResult, Statement,
    TransactionTrait as _,
};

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
/// [`Read`]. It never takes the write permission: on SQLite it reads on the read pool (same file, WAL — every
/// commit is visible, and an open write transaction does not block it, nor does it block one); on Postgres it reads
/// on the main database (the read pool, or the write pool when the read pool points at a replica — then each
/// statement runs in its own `READ ONLY` transaction). Reads only: no `insert` / `update` / `delete`, and a
/// statement that would write (`sql(…).execute()`, a hand-written `UPDATE` through `sql(…).all()`) is refused.
///
/// Cost: on SQLite and on Postgres without a replica, one round trip per statement, like [`Read`]. On Postgres with a
/// replica, each statement takes a connection of the write pool and adds the `BEGIN … READ ONLY` / `COMMIT` round
/// trips; keep it for reads that must see the latest commit, and never call it while holding every connection of
/// the write pool in open [`Tx`]s (it would wait for one).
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
    pub(crate) connection: &'a DatabaseConnection,
    // Kết nối không tự cấm ghi (pool ghi của Postgres khi có bản sao đọc): mỗi câu chạy trong transaction READ ONLY.
    pub(crate) read_only_transaction: bool,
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
// không là `Executor` — không đường nào chạy câu ghi trên nó ngoài `Connection::execute`, và hàm đó từ chối.
impl<A: Access> Handle for Latest<'_, A> {
    type Access = A;
    fn access(&self) -> &A {
        &self.access
    }
    fn connection(&self) -> Connection<'_> {
        Connection(
            Inner::Latest(self.connection, self.read_only_transaction),
            self.access.tenant(),
            self.access.control_plane_rows(),
        )
    }
}

// Câu đọc của `Latest`. Kết nối không tự cấm ghi thì bọc transaction READ ONLY: câu ghi viết tay lọt qua `all`
// (`UPDATE … RETURNING`) bị chính database từ chối.
pub(super) async fn latest_all(
    connection: &DatabaseConnection,
    read_only_transaction: bool,
    statement: Statement,
) -> Result<Vec<QueryResult>, DbErr> {
    if !read_only_transaction {
        return ConnectionTrait::query_all_raw(connection, statement).await;
    }
    let transaction = connection.begin_with_config(None, Some(AccessMode::ReadOnly)).await?;
    let rows = ConnectionTrait::query_all_raw(&transaction, statement).await?;
    transaction.commit().await?;
    Ok(rows)
}

pub(super) fn latest_refuses_writes() -> DbErr {
    DbErr::Custom(
        "the latest-read handle of `db` only reads; write in a transaction (`begin_write`)"
            .to_owned(),
    )
}
