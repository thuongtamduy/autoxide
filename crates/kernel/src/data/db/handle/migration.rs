//! The handle a data step of a migration gets ([`MigrationDb`]).

use sea_orm::{ConnectionTrait, DbBackend};

use super::{
    Connection, EveryTenant, Executor, Handle, Inner, RawConnection, sealed, sealed_executor,
};
use crate::config::DatabaseBackend;

/// The handle of a migration's data step (`plan.data(…)`): hand-written SQL (`sql`) on the migration's own
/// transaction, across every tenant (a migration runs once for the whole database). Use `sql`, not the
/// record queries: records follow the current schema, while a migration runs on the schema of its own time.
//
// Bọc kết nối thô của transaction migration (`Inner::Legacy`): không gắn khách, nên chốt chặn khách không áp —
// migration chạy một lần cho mọi khách.
pub struct MigrationDb<'a> {
    connection: &'a (dyn RawConnection + 'a),
    access: EveryTenant,
}

impl<'a> MigrationDb<'a> {
    pub(crate) fn of<C: ConnectionTrait>(connection: &'a C) -> Self {
        MigrationDb { connection, access: EveryTenant }
    }

    /// The database the migration runs on.
    pub fn backend(&self) -> DatabaseBackend {
        backend_of(self.connection.backend())
    }
}

pub(crate) fn backend_of(backend: DbBackend) -> DatabaseBackend {
    match backend {
        DbBackend::Postgres => DatabaseBackend::Postgres,
        // Kernel chỉ mở được SQLite và Postgres (`DatabaseUrl` từ chối loại khác).
        _ => DatabaseBackend::Sqlite,
    }
}

impl std::fmt::Debug for MigrationDb<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MigrationDb").finish_non_exhaustive()
    }
}

impl sealed::Sealed for MigrationDb<'_> {}

impl Handle for MigrationDb<'_> {
    type Access = EveryTenant;
    fn access(&self) -> &EveryTenant {
        &self.access
    }
    fn connection(&self) -> Connection<'_> {
        Connection(Inner::Legacy(self.connection), None, false)
    }
}

// `Executor`: hàm kernel nhận `Executor` (và `Via` cho phần đọc catalog của `tenancy::migration::adopt`) chạy được trên
// transaction của migration.
impl sealed_executor::Sealed for MigrationDb<'_> {}

impl Executor for MigrationDb<'_> {
    fn executor(&self) -> Connection<'_> {
        self.connection()
    }
}
