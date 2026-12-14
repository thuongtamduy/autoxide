//! [`Executor`]: how the kernel's own functions (`Outbox::record`, `OneTimeTokens`, permission checks…) run their
//! statements on a handle of `db`, and the kernel-only bridges to it (`Raw`, `Via`).

use sea_orm::{ConnectionTrait, DbBackend, DbErr, ExecResult, QueryResult, Statement};

use super::{Access, Connection, Handle as _, Inner, Latest, Read, Tx};

/// What a kernel function that reads or writes alongside a module accepts (`Outbox::record`, `SyncLog`,
/// `Principal::require_at`, `OneTimeTokens`…): a handle of `db` ([`TenantTx`](crate::db::TenantTx), [`TenantRead`](crate::db::TenantRead)…), so the kernel's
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

pub(super) mod sealed_executor {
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

    pub(crate) fn from_connection(connection: Connection<'a>) -> Self {
        Via(connection)
    }
}

impl Via<'_> {
    // Chốt chặn lúc chạy trên câu của kernel, như trên đường của `db` (`Connection::all`): câu chạm bảng cấp khách
    // mà không lọc theo khách của handle bị từ chối; handle của `ControlPlane::tenant` chỉ nhận bảng control-plane.
    // Kết nối thô của kernel (khách `None`) không bị chặn. Lỗi dạng `DbErr` vì `Via` theo chữ ký của SeaORM; nguyên
    // nhân đã ghi log ở `guard::check`.
    fn guarded(&self, statement: &Statement) -> Result<(), DbErr> {
        super::super::guard::check(self.0.1, statement)
            .and_then(|()| super::super::guard::check_control_plane(self.0.2, statement))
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
impl<A: Access> sealed_executor::Sealed for Latest<'_, A> {}
impl<A: Access> sealed_executor::Sealed for Tx<A> {}

impl<A: Access> Executor for Read<'_, A> {
    fn executor(&self) -> Connection<'_> {
        self.connection()
    }
}

// `Latest` như `Read`: hàm kernel chỉ đọc (cây tổ chức, phạm vi của bên gọi) chạy được trên bản vừa commit; hàm kernel
// ghi qua nó bị database từ chối (kết nối chỉ đọc), như với `Read`.
impl<A: Access> Executor for Latest<'_, A> {
    fn executor(&self) -> Connection<'_> {
        self.connection()
    }
}

impl<A: Access> Executor for Tx<A> {
    fn executor(&self) -> Connection<'_> {
        self.connection()
    }
}
