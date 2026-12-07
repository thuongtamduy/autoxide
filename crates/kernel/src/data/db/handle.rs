//! Handles: the only way to reach the database through `db`. The handle decides the tenant: a tenant handle
//! filters every tenant record by its tenant, a control-plane handle accepts only global records, and
//! scanning every tenant is a separate, named handle.

use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, DbErr, ExecResult,
    QueryResult, Statement,
};
use uuid::Uuid;

use super::record::{Global, Record, Scope, Tenant};
use crate::database::Database;
use crate::error::Error;
use crate::tenancy::TenantContext;

mod latest;
mod migration;

pub use latest::{AllTenantsLatest, GlobalLatest, Latest, TenantLatest};
pub use migration::MigrationDb;
#[cfg(feature = "host")]
pub(crate) use migration::backend_of;

mod sealed {
    pub trait Sealed {}
}

/// Who a handle reads for. Sealed: a module cannot make a handle without the kernel.
pub trait Access: sealed::Sealed + Send + Sync {
    /// The tenant every tenant record is filtered by; `None` for the control plane and for "all tenants".
    #[doc(hidden)]
    fn tenant(&self) -> Option<Uuid>;
    /// Tenant records only on the control-plane tables modules declare (`ControlPlane::tenant`).
    #[doc(hidden)]
    fn control_plane_rows(&self) -> bool {
        false
    }
}

/// Access of one tenant (`tenant.db()`, or `ControlPlane::tenant` on the control-plane tables).
#[derive(Debug, Clone, Copy)]
// Trường thứ hai: handle của `ControlPlane::tenant` — chỉ nhận record cấp khách của bảng control-plane.
pub struct InTenant(pub(crate) Uuid, pub(crate) bool);

/// Access of the control plane: global records only (`context.control_plane()`).
#[derive(Debug, Clone, Copy)]
pub struct ControlPlaneOnly;

/// Access across every tenant, with a reason (`control_plane.all_tenants("…")`).
#[derive(Debug, Clone, Copy)]
pub struct EveryTenant;

impl sealed::Sealed for InTenant {}
impl sealed::Sealed for ControlPlaneOnly {}
impl sealed::Sealed for EveryTenant {}

impl Access for InTenant {
    fn tenant(&self) -> Option<Uuid> {
        Some(self.0)
    }
    fn control_plane_rows(&self) -> bool {
        self.1
    }
}

impl Access for ControlPlaneOnly {
    fn tenant(&self) -> Option<Uuid> {
        None
    }
}

impl Access for EveryTenant {
    fn tenant(&self) -> Option<Uuid> {
        None
    }
}

/// Which handles accept records of a scope: [`Global`] records everywhere, [`Tenant`] records only on a
/// tenant handle or an "all tenants" handle. A tenant record on a control-plane handle does not compile:
///
/// ```compile_fail,E0277
/// # use autoxide_kernel::db::{GlobalRead, Queries as _, Record, TenantKey};
/// #[derive(Record)]
/// #[record(table = "kernel_doc_note", scope = tenant)]
/// struct Note { id: uuid::Uuid, tenant_id: TenantKey }
/// fn list(control_plane: &GlobalRead<'_>) { let _ = control_plane.find::<Note>(); }
/// ```
///
/// The same query on a tenant handle compiles (control: one token differs):
///
/// ```no_run
/// # use autoxide_kernel::db::{TenantRead, Queries as _, Record, TenantKey};
/// #[derive(Record)]
/// #[record(table = "kernel_doc_note", scope = tenant)]
/// struct Note { id: uuid::Uuid, tenant_id: TenantKey }
/// fn list(tenant: &TenantRead<'_>) { let _ = tenant.find::<Note>(); }
/// ```
pub trait AcceptedBy<A: Access>: Scope {}

impl<A: Access> AcceptedBy<A> for Global {}
impl AcceptedBy<InTenant> for Tenant {}
impl AcceptedBy<EveryTenant> for Tenant {}

/// Reads on the read connection (the read replica when configured).
///
/// A handle runs only the statements of `db` (and of the kernel functions that take an [`Executor`]): a
/// statement built with SeaORM does not run on it.
///
/// ```compile_fail,E0599
/// # use autoxide_kernel::db::TenantRead;
/// use sea_orm::ConnectionTrait as _;
/// fn raw(read: &TenantRead<'_>, statement: sea_orm::Statement) { let _ = read.query_all_raw(statement); }
/// ```
pub struct Read<'a, A> {
    pub(crate) connection: &'a DatabaseConnection,
    // Hàm theo dõi câu SQL (`Database::observe_statements`): cho câu đọc có trần thời gian chạy thẳng trên sqlx.
    pub(crate) observer: Option<&'a crate::database::StatementObserver>,
    pub(crate) access: A,
}

/// A write transaction. Dropped without [`commit`](Tx::commit), it rolls back.
pub struct Tx<A> {
    pub(crate) transaction: DatabaseTransaction,
    pub(crate) access: A,
}

/// A read-only view of the database as it was at one moment: every read through it sees the same state, even
/// while other transactions write (Postgres `REPEATABLE READ READ ONLY`; SQLite: a read transaction). On both
/// databases that moment is the snapshot's FIRST read, not the call that opened it: a change committed between
/// opening and the first read is seen. For
/// checks that compare many rows with each other, such as verifying a hash chain. `begin_snapshot` opens it on the
/// read connection (`RelocationContext::source_snapshot` on a connection that sees every committed change); end it
/// with [`finish`](Snapshot::finish) (dropping it does the same). Reads only: no `insert` / `update` / `delete`, and
/// a time limit (`within`) is not available on it.
pub struct Snapshot<A> {
    pub(crate) transaction: DatabaseTransaction,
    pub(crate) access: A,
}

/// Reads of one tenant.
pub type TenantRead<'a> = Read<'a, InTenant>;
/// A write transaction of one tenant.
pub type TenantTx = Tx<InTenant>;
/// Control-plane reads.
pub type GlobalRead<'a> = Read<'a, ControlPlaneOnly>;
/// A control-plane write transaction.
pub type GlobalTx = Tx<ControlPlaneOnly>;
/// Reads across every tenant.
pub type AllTenantsRead<'a> = Read<'a, EveryTenant>;
/// A write transaction across every tenant.
pub type AllTenantsTx = Tx<EveryTenant>;
/// A snapshot of one tenant.
pub type TenantSnapshot = Snapshot<InTenant>;
/// A snapshot across every tenant.
pub type AllTenantsSnapshot = Snapshot<EveryTenant>;

impl<A> std::fmt::Debug for Read<'_, A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Read").finish_non_exhaustive()
    }
}

impl<A> std::fmt::Debug for Snapshot<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Snapshot").finish_non_exhaustive()
    }
}

impl<A> std::fmt::Debug for Tx<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tx").finish_non_exhaustive()
    }
}

/// What every handle gives the query builders. Sealed.
pub trait Handle: sealed::Sealed + Sync {
    /// The access kind of the handle.
    type Access: Access;
    #[doc(hidden)]
    fn access(&self) -> &Self::Access;
    #[doc(hidden)]
    fn connection(&self) -> Connection<'_>;
}

impl<A: Access> sealed::Sealed for Read<'_, A> {}
impl<A: Access> sealed::Sealed for Tx<A> {}
impl<A: Access> sealed::Sealed for Snapshot<A> {}

impl<A: Access> Handle for Read<'_, A> {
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

impl<A: Access> Handle for Tx<A> {
    type Access = A;
    fn access(&self) -> &A {
        &self.access
    }
    fn connection(&self) -> Connection<'_> {
        Connection(
            Inner::Write(&self.transaction),
            self.access.tenant(),
            self.access.control_plane_rows(),
        )
    }
}

// Snapshot chỉ có phần đọc (`Queries`): các hàm ghi (`insert`, `update`, `delete`) chỉ cài cho `Tx`.
impl<A: Access> Handle for Snapshot<A> {
    type Access = A;
    fn access(&self) -> &A {
        &self.access
    }
    fn connection(&self) -> Connection<'_> {
        Connection(
            Inner::Write(&self.transaction),
            self.access.tenant(),
            self.access.control_plane_rows(),
        )
    }
}

impl<A: Access> Snapshot<A> {
    /// Ends the snapshot.
    pub async fn finish(self) -> Result<(), Error> {
        Ok(self.transaction.rollback().await?)
    }
}

impl<A: Access> Tx<A> {
    /// Commits the transaction.
    pub async fn commit(self) -> Result<(), Error> {
        Ok(self.transaction.commit().await?)
    }

    /// Rolls the transaction back (dropping it does the same).
    pub async fn rollback(self) -> Result<(), Error> {
        Ok(self.transaction.rollback().await?)
    }

    /// Locks by name until the transaction ends, when there is no stable row to lock (Postgres advisory lock;
    /// SQLite: a write transaction already holds the whole database). On a tenant handle the name is prefixed
    /// with the tenant, so two tenants never wait on each other. Prefix `key` with the module
    /// (`catalog.similar:<…>`).
    pub async fn lock_key(&self, key: &str) -> Result<(), Error> {
        let key = match self.access.tenant() {
            Some(tenant) => format!("{tenant}:{key}"),
            None => key.to_owned(),
        };
        Ok(crate::rows::lock_key(&self.transaction, &key).await?)
    }
}

/// The connection behind a handle. Opaque: nothing in it is reachable outside the kernel.
#[doc(hidden)]
// Trường thứ hai: khách của handle (`None` cho control-plane, mọi khách và kết nối cũ) — mọi câu chạy qua đây được
// chốt chặn lúc chạy kiểm trước (`super::guard`).
// Trường thứ ba: handle của `ControlPlane::tenant` — chốt lúc chạy từ chối bảng cấp khách không phải control-plane.
#[derive(Clone, Copy)]
pub struct Connection<'a>(Inner<'a>, Option<Uuid>, bool);

#[derive(Clone, Copy)]
enum Inner<'a> {
    Read(&'a DatabaseConnection, Option<&'a crate::database::StatementObserver>),
    Write(&'a DatabaseTransaction),
    // Kết nối thô của chính kernel (`Raw`): không gắn khách, nên chốt chặn khách không áp.
    Legacy(&'a (dyn RawConnection + 'a)),
}

impl<'a> Connection<'a> {
    // Pool của handle đọc (`Read`, `Latest`): câu chọn đường của kernel (mẫu dòng của chỉ mục "chứa") chạy trên đó.
    // Kết nối thô, KHÔNG qua chốt chặn khách: chỉ câu của kernel đã tự lọc khách (hay không đọc dữ liệu khách) được
    // chạy trên nó; không bao giờ trao cho module.
    pub(crate) fn read_pool(&self) -> Option<&'a DatabaseConnection> {
        match self.0 {
            Inner::Read(connection, _) => Some(connection),
            Inner::Write(_) | Inner::Legacy(_) => None,
        }
    }

    pub(crate) fn backend(&self) -> DbBackend {
        match self.0 {
            Inner::Read(connection, _) => connection.get_database_backend(),
            Inner::Write(transaction) => transaction.get_database_backend(),
            Inner::Legacy(connection) => connection.backend(),
        }
    }

    pub(crate) async fn all(&self, statement: Statement) -> Result<Vec<QueryResult>, Error> {
        super::guard::check(self.1, &statement)?;
        super::guard::check_control_plane(self.2, &statement)?;
        match self.0 {
            Inner::Read(connection, _) => {
                ConnectionTrait::query_all_raw(connection, statement).await
            }
            Inner::Write(transaction) => {
                ConnectionTrait::query_all_raw(transaction, statement).await
            }
            Inner::Legacy(connection) => connection.raw_query_all(statement).await,
        }
        .map_err(super::write::write_error)
    }

    // Như `all`, database dừng câu sau `limit` (`super::bounded`). Chỉ trên handle đọc: transaction
    // ghi không mở được transaction chỉ đọc riêng, và câu ghi không nên bị cắt giữa chừng.
    pub(crate) async fn all_within(
        &self,
        statement: Statement,
        limit: std::time::Duration,
    ) -> Result<Vec<QueryResult>, Error> {
        super::guard::check(self.1, &statement)?;
        super::guard::check_control_plane(self.2, &statement)?;
        match self.0 {
            Inner::Read(connection, observer) => {
                super::bounded::all_within(connection, observer, statement, limit).await
            }
            Inner::Write(_) | Inner::Legacy(_) => {
                Err(Error::internal("a time limit applies only to reads on a read handle of `db`"))
            }
        }
    }

    pub(crate) async fn execute(&self, statement: Statement) -> Result<u64, Error> {
        super::guard::check(self.1, &statement)?;
        super::guard::check_control_plane(self.2, &statement)?;
        Ok(match self.0 {
            Inner::Read(connection, _) => ConnectionTrait::execute_raw(connection, statement).await,
            Inner::Write(transaction) => ConnectionTrait::execute_raw(transaction, statement).await,
            Inner::Legacy(connection) => connection.raw_execute(statement).await,
        }
        .map_err(super::write::write_error)?
        .rows_affected())
    }

    pub(crate) fn build(&self, statement: &impl sea_orm::StatementBuilder) -> Statement {
        statement.build(&self.backend())
    }
}

/// `tenant.db()`: the handles of one tenant. Every record of scope `Tenant` read or written through them is
/// filtered by this tenant.
#[derive(Debug, Clone, Copy)]
pub struct TenantDb<'a> {
    database: &'a Database,
    tenant: Uuid,
    // Handle của `ControlPlane::tenant`: chỉ bảng control-plane (bảng của khách ở database của khách, không ở đây).
    control_plane: bool,
}

impl<'a> TenantDb<'a> {
    pub(crate) fn new(tenant: &'a TenantContext) -> Self {
        TenantDb {
            database: tenant.database(),
            tenant: tenant.id().as_uuid(),
            control_plane: false,
        }
    }

    /// Reads (read connection).
    pub fn read(&self) -> TenantRead<'a> {
        Read {
            connection: self.database.read(),
            observer: self.database.statement_observer(),
            access: InTenant(self.tenant, self.control_plane),
        }
    }

    /// Reads of this tenant that see every committed change, without a write transaction ([`Latest`]).
    pub fn read_latest(&self) -> TenantLatest<'a> {
        Latest {
            connection: self.database.fresh_connection(),
            observer: self.database.statement_observer(),
            access: InTenant(self.tenant, self.control_plane),
        }
    }

    /// Opens a write transaction (`BEGIN IMMEDIATE` on SQLite).
    pub async fn begin_write(&self) -> Result<TenantTx, Error> {
        Ok(Tx {
            transaction: self.database.begin_write().await?,
            access: InTenant(self.tenant, self.control_plane),
        })
    }

    /// Opens a [`Snapshot`] of this tenant (read connection).
    pub async fn begin_snapshot(&self) -> Result<TenantSnapshot, Error> {
        Ok(Snapshot {
            transaction: self.database.begin_snapshot().await?,
            access: InTenant(self.tenant, self.control_plane),
        })
    }

    /// Runs `work` — which opens its own transaction with [`begin_write`](Self::begin_write) and commits it — and
    /// runs it again when the database reports a passing write conflict (Postgres deadlock or serialization
    /// failure, SQLite busy), with short growing waits. **`work` must tolerate being rerun**: reread everything
    /// inside it, and do nothing outside the database there (no mail, no network). Same rules as
    /// [`Database::write_with_retry`](crate::database::Database::write_with_retry).
    ///
    /// ```ignore
    /// // `move` + a reference: each run creates a new future borrowing the same data.
    /// let db = tenant.db();
    /// let order = &order;
    /// db.write_with_retry(move || async move {
    ///     let transaction = db.begin_write().await?;
    ///     pay(&transaction, order).await?;
    ///     transaction.commit().await
    /// })
    /// .await?;
    /// ```
    pub async fn write_with_retry<T, F, Work>(&self, work: F) -> Result<T, Error>
    where
        F: FnMut() -> Work,
        Work: Future<Output = Result<T, Error>>,
    {
        self.database.write_with_retry(work).await
    }
}

/// The control-plane handles of one module, from `StartContext::kernel::<ControlPlane>()` (modules that own global
/// tables, such as `auth` and `plans`). Global records only; scanning every tenant is
/// [`all_tenants`](Self::all_tenants).
#[derive(Clone)]
pub struct ControlPlane {
    database: Database,
    module: &'static str,
    // Lý do xuyên khách module khai (`Manifest::cross_tenant`), kiểm ở `sweep_all_tenants`. Handle của chính kernel và
    // handle test dựng tay nhận mọi lý do.
    reasons: crate::tenancy::directory::DeclaredReasons,
}

impl std::fmt::Debug for ControlPlane {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ControlPlane").field("module", &self.module).finish_non_exhaustive()
    }
}

impl ControlPlane {
    pub(crate) fn new(database: Database, module: &'static str) -> Self {
        ControlPlane {
            database,
            module,
            reasons: crate::tenancy::directory::DeclaredReasons::any(),
        }
    }

    // Handle của một module: chỉ nhận lý do module khai.
    pub(crate) fn declared(
        database: Database,
        module: &'static str,
        reasons: impl IntoIterator<Item = crate::tenancy::CrossTenant>,
    ) -> Self {
        ControlPlane {
            database,
            module,
            reasons: crate::tenancy::directory::DeclaredReasons::of(reasons),
        }
    }

    /// Control-plane reads.
    pub fn read(&self) -> GlobalRead<'_> {
        Read {
            connection: self.database.read(),
            observer: self.database.statement_observer(),
            access: ControlPlaneOnly,
        }
    }

    /// Control-plane reads that see every committed change, without a write transaction ([`Latest`]).
    pub fn read_latest(&self) -> GlobalLatest<'_> {
        Latest {
            connection: self.database.fresh_connection(),
            observer: self.database.statement_observer(),
            access: ControlPlaneOnly,
        }
    }

    /// A control-plane write transaction.
    pub async fn begin_write(&self) -> Result<GlobalTx, Error> {
        Ok(Tx { transaction: self.database.begin_write().await?, access: ControlPlaneOnly })
    }

    /// Handles that read and write tenant records of **every** tenant, without the tenant filter: jobs that
    /// sweep all tenants, platform reports. `reason` says why, in a few words; each use is counted in the
    /// metric `kernel_all_tenant_queries{module}`, so the sweeps of a module are visible. Being replaced by
    /// [`sweep_all_tenants`](Self::sweep_all_tenants), which takes a declared reason; removed before 1.0.
    pub fn all_tenants(&self, reason: &'static str) -> AllTenants<'_> {
        AllTenants::counted(&self.database, self.module, reason)
    }

    /// Handles that read and write tenant records of **every** tenant on the control database, without the tenant
    /// filter: jobs that sweep all tenants' control-plane rows, platform reports. `reason` is one the module declares in
    /// [`Manifest::cross_tenant`](crate::module::Manifest::cross_tenant); another reason is refused (`internal_error`).
    /// Each use is counted in `kernel_cross_tenant_access_total{module, kind = "sweep"}` and
    /// `kernel_all_tenant_queries{module}`. Replaces [`all_tenants`](Self::all_tenants), which goes before 1.0.
    pub fn sweep_all_tenants(
        &self,
        reason: &crate::tenancy::CrossTenant,
    ) -> Result<AllTenants<'_>, Error> {
        self.reasons.admit(self.module, reason, crate::tenancy::directory::Kind::Sweep)?;
        Ok(AllTenants::counted(&self.database, self.module, reason.key()))
    }

    /// Handles of one tenant on the control-plane database: the rows of `tenant` in the control-plane tables that
    /// carry a `tenant_id` (a subscription, a usage counter, a billing period). They work exactly like `tenant.db()`
    /// — every tenant record read, updated or deleted is filtered by `tenant`, an insert of a row of another tenant
    /// is refused before anything is sent, the runtime tenant guard checks every statement — but on this database,
    /// wherever the tenant's own data is placed. A tenant record whose table is not a declared control-plane table
    /// (`control_plane_tables`) is refused before anything is sent: the tenant's own tables live in the tenant's
    /// database (`tenant.db()`). Global records run as usual. Not a sweep: not counted in
    /// `kernel_all_tenant_queries`. A query over several tenants uses [`all_tenants`](Self::all_tenants).
    pub fn tenant(&self, tenant: crate::tenancy::TenantId) -> TenantDb<'_> {
        TenantDb { database: &self.database, tenant: tenant.as_uuid(), control_plane: true }
    }

    /// Like [`all_tenants`](Self::all_tenants), on another database of the installation: a placement's own
    /// database, from [`DatabaseRegistry::databases`](crate::tenancy::DatabaseRegistry::databases). For a check
    /// or a sweep that must look at every database (`autoxide doctor` verifying every tenant's data). Counted in
    /// the same metric under this module.
    pub fn all_tenants_in<'d>(
        &self,
        database: &'d Database,
        reason: &'static str,
    ) -> AllTenants<'d> {
        AllTenants::counted(database, self.module, reason)
    }
}

/// See [`ControlPlane::all_tenants`].
#[derive(Debug, Clone, Copy)]
pub struct AllTenants<'a> {
    // `pub(crate)`: bộ dựng cho test kit (`host::testing::all_tenants`) mở handle không qua đếm số đo.
    pub(crate) database: &'a Database,
}

impl<'a> AllTenants<'a> {
    // Mọi đường mở handle quét mọi khách đi qua đây: đếm theo module (số đo) và ghi lý do (log debug).
    pub(crate) fn counted(database: &'a Database, module: &str, reason: &'static str) -> Self {
        metrics::counter!("kernel_all_tenant_queries", "module" => module.to_owned()).increment(1);
        tracing::debug!(module, reason, "query across every tenant");
        AllTenants { database }
    }

    /// Reads across every tenant.
    pub fn read(&self) -> AllTenantsRead<'a> {
        Read {
            connection: self.database.read(),
            observer: self.database.statement_observer(),
            access: EveryTenant,
        }
    }

    /// Reads across every tenant that see every committed change, without a write transaction ([`Latest`]).
    pub fn read_latest(&self) -> AllTenantsLatest<'a> {
        Latest {
            connection: self.database.fresh_connection(),
            observer: self.database.statement_observer(),
            access: EveryTenant,
        }
    }

    /// A write transaction across every tenant.
    pub async fn begin_write(&self) -> Result<AllTenantsTx, Error> {
        Ok(Tx { transaction: self.database.begin_write().await?, access: EveryTenant })
    }

    /// A [`Snapshot`] across every tenant (read connection).
    pub async fn begin_snapshot(&self) -> Result<AllTenantsSnapshot, Error> {
        Ok(Snapshot { transaction: self.database.begin_snapshot().await?, access: EveryTenant })
    }

    // Snapshot luôn thấy dữ liệu mới nhất (`Database::begin_fresh_snapshot`): việc của kernel cần đọc đúng dữ liệu
    // vừa commit, như đọc nguồn khi tách / gộp khách.
    pub(crate) async fn begin_fresh_snapshot(&self) -> Result<AllTenantsSnapshot, Error> {
        Ok(Snapshot {
            transaction: self.database.begin_fresh_snapshot().await?,
            access: EveryTenant,
        })
    }
}

/// Whether the handle accepts records of `R` (always true where it compiles; the bound is the check).
pub(crate) fn tenant_of_handle<H: Handle, R: Record>(handle: &H) -> Option<Uuid>
where
    R::Scope: AcceptedBy<H::Access>,
{
    if R::Scope::TENANT { handle.access().tenant() } else { None }
}

/// What a kernel function that reads or writes alongside a module accepts (`Outbox::record`, `SyncLog`,
/// `Principal::require_at`, `OneTimeTokens`…): a handle of `db` ([`TenantTx`], [`TenantRead`]…), so the kernel's
/// own statements join the module's transaction. These functions build their statements themselves and filter
/// by tenant themselves: through `Executor`, a handle only runs the kernel's own statements. Pass a write
/// transaction to a function that writes; a read handle refuses writes when the statement runs.
///
/// Sealed: only the handles of `db` are `Executor`; another crate cannot implement it, and a raw database
/// connection is not one.
pub trait Executor: sealed_executor::Sealed + Sync {
    #[doc(hidden)]
    fn executor(&self) -> Connection<'_>;
}

mod sealed_executor {
    // Niêm phong: chỉ handle của `db` (cài ở cuối file) là `Executor`; crate ngoài không cài được.
    pub trait Sealed {}
}

// Phần gọi được qua `dyn` của `ConnectionTrait` (trait đó có hàm generic nên không dùng `dyn` trực tiếp được).
#[async_trait::async_trait]
pub(crate) trait RawConnection: Sync {
    fn backend(&self) -> DbBackend;
    async fn raw_execute(&self, statement: Statement) -> Result<ExecResult, DbErr>;
    async fn raw_execute_unprepared(&self, sql: &str) -> Result<ExecResult, DbErr>;
    async fn raw_query_one(&self, statement: Statement) -> Result<Option<QueryResult>, DbErr>;
    async fn raw_query_all(&self, statement: Statement) -> Result<Vec<QueryResult>, DbErr>;
}

#[async_trait::async_trait]
impl<C: ConnectionTrait> RawConnection for C {
    fn backend(&self) -> DbBackend {
        self.get_database_backend()
    }
    async fn raw_execute(&self, statement: Statement) -> Result<ExecResult, DbErr> {
        ConnectionTrait::execute_raw(self, statement).await
    }
    async fn raw_execute_unprepared(&self, sql: &str) -> Result<ExecResult, DbErr> {
        ConnectionTrait::execute_unprepared(self, sql).await
    }
    async fn raw_query_one(&self, statement: Statement) -> Result<Option<QueryResult>, DbErr> {
        ConnectionTrait::query_one_raw(self, statement).await
    }
    async fn raw_query_all(&self, statement: Statement) -> Result<Vec<QueryResult>, DbErr> {
        ConnectionTrait::query_all_raw(self, statement).await
    }
}

/// A raw connection of the kernel (`Database::read()`, `begin_write()`…) as an [`Executor`], for the kernel's own
/// code that mixes SeaORM statements with a kernel function taking an `Executor` on the same transaction. No tenant:
/// the tenant guard does not apply, as on a raw connection. Kernel-only: outside the kernel only the handles of `db`
/// are `Executor`.
pub(crate) struct Raw<'a>(&'a (dyn RawConnection + 'a));

impl<'a> Raw<'a> {
    pub(crate) fn of<C: ConnectionTrait>(connection: &'a C) -> Self {
        Raw(connection)
    }
}

impl sealed_executor::Sealed for Raw<'_> {}

impl Executor for Raw<'_> {
    fn executor(&self) -> Connection<'_> {
        Connection(Inner::Legacy(self.0), None, false)
    }
}

/// The connection of an [`Executor`], as a `ConnectionTrait` for the kernel's own statements. Kernel-only: it is
/// never handed to a module.
pub(crate) struct Via<'a>(Connection<'a>);

impl<'a> Via<'a> {
    pub(crate) fn of<E: Executor + ?Sized>(executor: &'a E) -> Self {
        Via(executor.executor())
    }
}

impl Via<'_> {
    // Chốt chặn lúc chạy trên câu của kernel, như trên đường của `db` (`Connection::all`): câu chạm bảng cấp khách
    // mà không lọc theo khách của handle bị từ chối; handle của `ControlPlane::tenant` chỉ nhận bảng control-plane.
    // Kết nối thô của kernel (khách `None`) không bị chặn. Lỗi dạng `DbErr` vì `Via` theo chữ ký của SeaORM; nguyên
    // nhân đã ghi log ở `guard::check`.
    fn guarded(&self, statement: &Statement) -> Result<(), DbErr> {
        super::guard::check(self.0.1, statement)
            .and_then(|()| super::guard::check_control_plane(self.0.2, statement))
            .map_err(|error| {
                DbErr::Custom(format!("statement refused by the tenant guard: {error}"))
            })
    }

    // Câu không tham số không gắn được khách nên không lọc được: handle của khách từ chối luôn.
    fn unprepared_allowed(&self) -> Result<(), DbErr> {
        match self.0.1 {
            Some(_) => Err(DbErr::Custom(
                "a statement without parameters cannot filter by tenant; it is refused on a tenant handle"
                    .to_owned(),
            )),
            None => Ok(()),
        }
    }
}

#[async_trait::async_trait]
impl ConnectionTrait for Via<'_> {
    fn get_database_backend(&self) -> DbBackend {
        self.0.backend()
    }
    async fn execute_raw(&self, statement: Statement) -> Result<ExecResult, DbErr> {
        self.guarded(&statement)?;
        match self.0.0 {
            Inner::Read(connection, _) => ConnectionTrait::execute_raw(connection, statement).await,
            Inner::Write(transaction) => ConnectionTrait::execute_raw(transaction, statement).await,
            Inner::Legacy(connection) => connection.raw_execute(statement).await,
        }
    }
    async fn execute_unprepared(&self, sql: &str) -> Result<ExecResult, DbErr> {
        self.unprepared_allowed()?;
        match self.0.0 {
            Inner::Read(connection, _) => {
                ConnectionTrait::execute_unprepared(connection, sql).await
            }
            Inner::Write(transaction) => {
                ConnectionTrait::execute_unprepared(transaction, sql).await
            }
            Inner::Legacy(connection) => connection.raw_execute_unprepared(sql).await,
        }
    }
    async fn query_one_raw(&self, statement: Statement) -> Result<Option<QueryResult>, DbErr> {
        self.guarded(&statement)?;
        match self.0.0 {
            Inner::Read(connection, _) => {
                ConnectionTrait::query_one_raw(connection, statement).await
            }
            Inner::Write(transaction) => {
                ConnectionTrait::query_one_raw(transaction, statement).await
            }
            Inner::Legacy(connection) => connection.raw_query_one(statement).await,
        }
    }
    async fn query_all_raw(&self, statement: Statement) -> Result<Vec<QueryResult>, DbErr> {
        self.guarded(&statement)?;
        match self.0.0 {
            Inner::Read(connection, _) => {
                ConnectionTrait::query_all_raw(connection, statement).await
            }
            Inner::Write(transaction) => {
                ConnectionTrait::query_all_raw(transaction, statement).await
            }
            Inner::Legacy(connection) => connection.raw_query_all(statement).await,
        }
    }
}

// Handle của `db` là `Executor`: hàm kernel tự dựng câu và tự lọc khách nhận handle của module (gắn vào transaction
// của module). Không cài `ConnectionTrait` (trait của SeaORM) cho handle: module không chạy câu SeaORM tự dựng trên đó.
// `Via` (kết nối của một `Executor` khi kernel cần `ConnectionTrait`) vẫn là `Executor` với đúng khách và chốt chặn
// của handle gốc: hàm kernel gọi hàm kernel khác trên cùng transaction.
impl sealed_executor::Sealed for Via<'_> {}

impl Executor for Via<'_> {
    fn executor(&self) -> Connection<'_> {
        self.0
    }
}

impl<A: Access> sealed_executor::Sealed for Read<'_, A> {}
impl<A: Access> sealed_executor::Sealed for Tx<A> {}

impl<A: Access> Executor for Read<'_, A> {
    fn executor(&self) -> Connection<'_> {
        self.connection()
    }
}

impl<A: Access> Executor for Tx<A> {
    fn executor(&self) -> Connection<'_> {
        self.connection()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Câu của kernel chạy qua `Executor` của handle khách (`Outbox::record`, kiểm quyền…) vẫn qua chốt chặn khách như
    // khi còn cầu `ConnectionTrait`: thiếu lọc khách hay không tham số thì bị từ chối TRƯỚC khi tới database. Kết nối
    // ở đây không nối database nào: câu lọt qua chốt thì hỏng ở bước sau với lỗi khác.
    #[tokio::test]
    async fn cau_cua_kernel_tren_handle_khach_van_qua_chot_chan() {
        super::super::guard::register_tenant_tables(["kernel_t_via"]);
        let connection = DatabaseConnection::default();
        let tenant = Uuid::from_u128(7);
        let read =
            Read { connection: &connection, observer: None, access: InTenant(tenant, false) };
        let via = Via::of(&read);
        let statement = |sql: &str, values: Vec<sea_orm::Value>| {
            crate::database::statement(DbBackend::Sqlite, sql, values)
        };

        let unscoped = statement("SELECT id FROM kernel_t_via", Vec::new());
        let refused = via.query_all_raw(unscoped).await.unwrap_err().to_string();
        assert!(refused.contains("tenant guard"), "{refused}");
        let other = statement(
            "DELETE FROM kernel_t_via WHERE tenant_id = ?",
            vec![Uuid::from_u128(8).into()],
        );
        let refused = via.execute_raw(other).await.unwrap_err().to_string();
        assert!(refused.contains("tenant guard"), "{refused}");
        let refused =
            via.execute_unprepared("DELETE FROM kernel_t_via").await.unwrap_err().to_string();
        assert!(refused.contains("without parameters"), "{refused}");

        let scoped =
            statement("SELECT id FROM kernel_t_via WHERE tenant_id = ?", vec![tenant.into()]);
        let passed = via.query_all_raw(scoped).await.unwrap_err().to_string();
        assert!(!passed.contains("tenant guard"), "{passed}");
    }
}
