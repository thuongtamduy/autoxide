//! Reads with a time limit ([`Sql::within`](super::Sql::within)): the database itself stops the query when it
//! runs past the limit, and when the caller stops waiting (the future is dropped), so a slow query never keeps a
//! connection busy after nobody needs its answer.
//!
//! - Postgres: a read-only transaction with `SET LOCAL statement_timeout` (only for that transaction; the
//!   connection goes back to the pool unchanged). Stopped: SQLSTATE `57014`.
//! - SQLite: a progress handler on one connection of the read pool, removed before the connection goes back to the
//!   pool. Stopped: `SQLITE_INTERRUPT`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use sea_orm::sqlx;
use sea_orm::{
    AccessMode, ConnectionTrait as _, DatabaseConnection, DbBackend, DbErr, QueryResult,
    RuntimeErr, Statement, TransactionTrait as _,
};

use crate::error::Error;

/// Code of the error a read with a time limit returns when the database stopped it
/// ([`is_query_timeout`]).
pub const QUERY_TIMEOUT: &str = "db.query_timeout";

/// Whether `error` is a read stopped at its time limit ([`QUERY_TIMEOUT`]); the service turns it into its own
/// code.
pub fn is_query_timeout(error: &Error) -> bool {
    error.code() == QUERY_TIMEOUT
}

fn query_timeout() -> Error {
    // Mã viết thẳng (không qua hằng) để `cargo xtask check` thấy nó có bản dịch.
    Error::unavailable("db.query_timeout", "The query ran longer than its time limit.")
}

// SQLite gọi progress handler sau mỗi chừng này lệnh của máy ảo: đủ thưa để không tốn, đủ dày để dừng trong vài ms.
const SQLITE_OPERATIONS: i32 = 1000;
// `SQLITE_INTERRUPT` (mã lỗi chính của SQLite).
const SQLITE_INTERRUPT: &str = "9";
// `query_canceled` của Postgres (cả `statement_timeout`).
const POSTGRES_CANCELED: &str = "57014";

/// Runs `statement` on the read connection, stopped by the database after `limit`.
pub(crate) async fn all_within(
    connection: &DatabaseConnection,
    statement: Statement,
    limit: Duration,
) -> Result<Vec<QueryResult>, Error> {
    match connection.get_database_backend() {
        DbBackend::Postgres => postgres(connection, statement, limit).await,
        DbBackend::Sqlite => sqlite(connection, statement, limit).await,
        backend => Err(Error::internal(format!("no time-limited read on {backend:?}"))),
    }
}

async fn postgres(
    connection: &DatabaseConnection,
    statement: Statement,
    limit: Duration,
) -> Result<Vec<QueryResult>, Error> {
    // Chờ kết nối của pool cũng tính vào trần: pool đầy thì không chờ quá `limit` (thời gian chờ chung của pool dài
    // hơn nhiều).
    let started = Instant::now();
    let opened =
        tokio::time::timeout(limit, connection.begin_with_config(None, Some(AccessMode::ReadOnly)));
    let transaction = opened.await.map_err(|_| query_timeout())??;
    let left = limit.saturating_sub(started.elapsed());
    let millis = left.as_millis().max(1);
    // `SET LOCAL`: chỉ trong transaction này; kết nối về pool với cấu hình cũ. Số nguyên do kernel tính, không
    // phải dữ liệu người dùng.
    transaction.execute_unprepared(&format!("SET LOCAL statement_timeout = {millis}")).await?;
    // Tiến trình server của kết nối này và giờ bắt đầu transaction (micro giây): người gọi thôi chờ thì huỷ câu của
    // nó (sqlx không tự huỷ khi future bị drop; không huỷ thì câu chạy tới trần). Giờ bắt đầu để lệnh huỷ đến trễ
    // không trúng câu của người khác khi kết nối đã về pool và được dùng lại.
    let row = transaction
        .query_one_raw(crate::database::statement(
            DbBackend::Postgres,
            format!("SELECT pg_backend_pid(), {XACT_START_MICROS}"),
            [],
        ))
        .await
        // Câu phụ này đã chạy dưới trần: máy bận (mở transaction chậm) thì nó cũng có thể bị dừng — vẫn là hết trần.
        .map_err(timeout_or)?
        .ok_or_else(|| Error::internal("pg_backend_pid() returned no row"))?;
    let pid = row.try_get_by_index::<i32>(0)?;
    let started = row.try_get_by_index::<i64>(1)?;
    let mut cancel = CancelOnDrop { connection: Some(connection.clone()), pid, started };
    let rows = transaction.query_all_raw(statement).await;
    cancel.connection = None;
    // ROLLBACK cũng chạy dưới trần (`SET LOCAL` còn hiệu lực tới hết transaction): trần ngắn, hay tín hiệu hết giờ
    // tới trễ, thì nó cũng bị dừng (57014). Khi đó transaction bị drop xếp lại ROLLBACK, sqlx gửi nó lúc trả kết
    // nối về pool (kết nối hỏng thì đóng hẳn) — không có transaction nào bị bỏ ngỏ, nên chỉ cần trả kết quả của câu.
    if let Err(error) = transaction.rollback().await
        && code(&error).as_deref() != Some(POSTGRES_CANCELED)
    {
        return Err(error.into());
    }
    rows.map_err(timeout_or)
}

// Lỗi của một câu chạy sau `SET LOCAL statement_timeout`: bị database dừng (57014) là hết trần, còn lại giữ nguyên.
fn timeout_or(error: DbErr) -> Error {
    if code(&error).as_deref() == Some(POSTGRES_CANCELED) { query_timeout() } else { error.into() }
}

// Giờ bắt đầu transaction hiện tại, micro giây từ epoch (`now()` là giờ bắt đầu transaction, cũng là
// `pg_stat_activity.xact_start`).
const XACT_START_MICROS: &str = "(extract(epoch FROM now()) * 1000000)::bigint";

// Drop khi câu Postgres còn chạy (người gọi thôi chờ): gửi `pg_cancel_backend` cho tiến trình của nó trên một
// kết nối khác của pool — chỉ khi tiến trình đó vẫn ở đúng transaction đã bắt đầu lúc `started`.
struct CancelOnDrop {
    connection: Option<DatabaseConnection>,
    pid: i32,
    started: i64,
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        let Some(connection) = self.connection.take() else { return };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        // `pid`, `started` là số nguyên server trả, không phải dữ liệu người dùng. Lọc theo giờ bắt đầu transaction:
        // câu đã xong và kết nối đang chạy transaction khác (của người khác) thì không huỷ gì.
        let sql = format!(
            "SELECT pg_cancel_backend(pid) FROM pg_stat_activity WHERE pid = {} \
             AND (extract(epoch FROM xact_start) * 1000000)::bigint = {}",
            self.pid, self.started
        );
        runtime.spawn(async move {
            if let Err(error) = connection.execute_unprepared(&sql).await {
                tracing::warn!(%error, "could not cancel a time-limited read");
            }
        });
    }
}

// Mã lỗi của database trong lỗi của SeaORM.
fn code(error: &DbErr) -> Option<String> {
    match error {
        DbErr::Query(RuntimeErr::SqlxError(error)) | DbErr::Exec(RuntimeErr::SqlxError(error)) => {
            database_code(error)
        }
        _ => None,
    }
}

fn database_code(error: &sqlx::Error) -> Option<String> {
    error.as_database_error().and_then(|error| error.code()).map(|code| code.into_owned())
}

async fn sqlite(
    connection: &DatabaseConnection,
    statement: Statement,
    limit: Duration,
) -> Result<Vec<QueryResult>, Error> {
    let arguments = sqlite_arguments(statement.values.map(|values| values.0).unwrap_or_default())?;
    let pool = connection.get_sqlite_connection_pool();
    let stop = Arc::new(AtomicBool::new(false));
    // Hạn tính từ lúc gọi: chờ kết nối của pool cũng tính vào trần (pool đầy thì không chờ quá `limit`).
    let deadline = Instant::now() + limit;
    let acquired =
        tokio::time::timeout(limit, pool.acquire()).await.map_err(|_| query_timeout())?;
    let mut guard = Guard { connection: Some(acquired.map_err(sqlx_error)?), stop: stop.clone() };
    let Some(pooled) = guard.connection.as_mut() else {
        return Err(Error::internal("time-limited read lost its connection"));
    };
    {
        let mut handle = pooled.lock_handle().await.map_err(sqlx_error)?;
        // Trả `false` thì SQLite dừng câu đang chạy (`SQLITE_INTERRUPT`). Kiểm cả cờ `stop`: future bị drop.
        handle.set_progress_handler(SQLITE_OPERATIONS, move || {
            !stop.load(Ordering::Relaxed) && Instant::now() < deadline
        });
    }
    let rows = sqlx::query_with(sqlx::AssertSqlSafe(statement.sql.as_str()), arguments)
        .fetch_all(&mut **pooled)
        .await;
    // Gỡ handler trước khi kết nối về pool: câu sau trên kết nối này không bị dừng nhầm.
    pooled.lock_handle().await.map_err(sqlx_error)?.remove_progress_handler();
    guard.finished();
    match rows {
        Ok(rows) => Ok(rows.into_iter().map(QueryResult::from).collect()),
        Err(error) if database_code(&error).as_deref() == Some(SQLITE_INTERRUPT) => {
            Err(query_timeout())
        }
        Err(error) => Err(sqlx_error(error)),
    }
}

fn sqlx_error(error: sqlx::Error) -> Error {
    Error::from(DbErr::Query(RuntimeErr::SqlxError(Arc::new(error))))
}

// Kết nối đang chạy câu có trần thời gian. Drop trước `finished` (người gọi thôi chờ): bật cờ
// `stop` để SQLite dừng câu ngay, và đóng kết nối thay vì trả về pool (handler còn gắn trên nó).
struct Guard {
    connection: Option<sqlx::pool::PoolConnection<sqlx::Sqlite>>,
    stop: Arc<AtomicBool>,
}

impl Guard {
    fn finished(&mut self) {
        // Trả kết nối về pool bình thường (handler đã gỡ).
        self.connection.take();
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(mut connection) = self.connection.take() {
            self.stop.store(true, Ordering::Relaxed);
            connection.close_on_drop();
        }
    }
}

// Giá trị của câu cho sqlx (SQLite). Chỉ các kiểu câu đọc dùng; kiểu khác là lỗi nội bộ, không đoán.
fn sqlite_arguments(values: Vec<sea_orm::Value>) -> Result<sqlx::sqlite::SqliteArguments, Error> {
    use sea_orm::Value;
    use sqlx::Arguments as _;
    let mut arguments = sqlx::sqlite::SqliteArguments::default();
    for value in values {
        let added = match value {
            Value::Bool(value) => arguments.add(value),
            Value::SmallInt(value) => arguments.add(value),
            Value::Int(value) => arguments.add(value),
            Value::BigInt(value) => arguments.add(value),
            Value::SmallUnsigned(value) => arguments.add(value.map(i64::from)),
            Value::Unsigned(value) => arguments.add(value.map(i64::from)),
            // `LIMIT` / `OFFSET` của bộ dựng câu: `u64`; SQLite lưu số nguyên có dấu 64 bit.
            Value::BigUnsigned(value) => {
                let value = value
                    .map(i64::try_from)
                    .transpose()
                    .map_err(|_| Error::internal("an unsigned value over i64 cannot be bound"))?;
                arguments.add(value)
            }
            Value::String(value) => arguments.add(value),
            // Ngày, giờ của kernel (`database::statement` gắn kiểu cho Postgres): SQLite nhận chuỗi, như sea-query-sqlx.
            Value::Enum(value) => arguments.add(match value {
                sea_orm::sea_query::OptionEnum::Some(value) => Some(value.value.into_owned()),
                sea_orm::sea_query::OptionEnum::None(_) => None,
            }),
            Value::Char(value) => arguments.add(value.map(|value| value.to_string())),
            Value::TinyInt(value) => arguments.add(value),
            Value::TinyUnsigned(value) => arguments.add(value),
            Value::Float(value) => arguments.add(value),
            Value::Double(value) => arguments.add(value),
            Value::Bytes(value) => arguments.add(value),
            Value::Uuid(value) => arguments.add(value),
            other => {
                return Err(Error::internal(format!(
                    "time-limited read cannot bind {other:?} on SQLite"
                )));
            }
        };
        added.map_err(|error| Error::internal(format!("bind: {error}")))?;
    }
    Ok(arguments)
}
