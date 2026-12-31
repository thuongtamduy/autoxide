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
    ConnAcquireErr, ConnectionTrait as _, DatabaseConnection, DbBackend, DbErr, QueryResult,
    RuntimeErr, Statement, Value, Values,
};
use sea_query_sqlx::SqlxValues;

use crate::database::StatementObserver;
use crate::error::Error;

/// Code of the error a read with a time limit returns when the database stopped it
/// ([`is_query_timeout`]).
// Chỉ đi ra ngoài qua `crate::unstable::db`: tắt feature `unstable` thì không ai gọi.
pub const QUERY_TIMEOUT: &str = "db.query_timeout";

/// Whether `error` is a read stopped at its time limit ([`QUERY_TIMEOUT`]); the service turns it into its own
/// code.
// Chỉ đi ra ngoài qua `crate::unstable::db`: tắt feature `unstable` thì không ai gọi.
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

/// Runs `statement` on the read connection, stopped by the database after `limit`. `observer`: the function that
/// sees every statement (`Database::observe_statements`), for the SQLite path that runs straight on sqlx.
pub(crate) async fn all_within(
    connection: &DatabaseConnection,
    observer: Option<&StatementObserver>,
    statement: Statement,
    limit: Duration,
) -> Result<Vec<QueryResult>, Error> {
    match connection.get_database_backend() {
        DbBackend::Postgres => postgres(connection, statement, limit).await,
        DbBackend::Sqlite => sqlite(connection, observer, statement, limit).await,
        backend => Err(Error::internal(format!("no time-limited read on {backend:?}"))),
    }
}

async fn postgres(
    connection: &DatabaseConnection,
    statement: Statement,
    limit: Duration,
) -> Result<Vec<QueryResult>, Error> {
    // Chờ kết nối của pool cũng tính vào trần: pool đầy thì không chờ quá `limit` (thời gian chờ chung của pool dài
    // hơn nhiều). Transaction chỉ đọc mở cùng một cách với snapshot (`database::begin_read_only`); câu chạy qua
    // SeaORM nên hàm theo dõi câu SQL (`observe_statements`) thấy chúng như mọi câu khác.
    let started = Instant::now();
    let opened = tokio::time::timeout(limit, crate::database::begin_read_only(connection, None));
    let transaction = opened.await.map_err(|_| query_timeout())??;
    let left = limit.saturating_sub(started.elapsed());
    let millis = left.as_millis().max(1);
    // `SET LOCAL`: chỉ trong transaction này; kết nối về pool với cấu hình cũ. Số nguyên do kernel tính, không
    // phải dữ liệu người dùng.
    transaction.execute_unprepared(&format!("SET LOCAL statement_timeout = {millis}")).await?;
    // Tiến trình server của kết nối này và giờ bắt đầu transaction (micro giây): người gọi thôi chờ thì huỷ câu của
    // nó (sqlx không tự huỷ khi future bị drop; không huỷ thì câu chạy tới trần). Giờ bắt đầu để lệnh huỷ đến trễ
    // không trúng câu của người khác khi kết nối đã về pool và được dùng lại.
    let backend = Statement::from_string(
        DbBackend::Postgres,
        format!("SELECT pg_backend_pid() AS pid, {XACT_START_MICROS} AS started"),
    );
    let row = transaction
        .query_one_raw(backend)
        .await
        // Câu phụ này đã chạy dưới trần: máy bận (mở transaction chậm) thì nó cũng có thể bị dừng — vẫn là hết trần.
        .map_err(timeout_or)?
        .ok_or_else(|| Error::internal("pg_backend_pid() returned no row"))?;
    let pid: i32 = row.try_get("", "pid")?;
    let started: i64 = row.try_get("", "started")?;
    let mut cancel = CancelOnDrop { connection: Some(connection.clone()), pid, started };
    let rows = transaction.query_all_raw(statement).await;
    cancel.connection = None;
    // ROLLBACK cũng chạy dưới trần (`SET LOCAL` còn hiệu lực tới hết transaction): trần ngắn, hay tín hiệu hết giờ
    // tới trễ, thì nó cũng bị dừng (57014). Khi đó kết nối về pool kèm ROLLBACK xếp hàng (sqlx gửi nó khi trả kết nối;
    // kết nối hỏng thì đóng hẳn) — không có transaction nào bị bỏ ngỏ, nên chỉ cần trả kết quả của câu.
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

// Giờ bắt đầu transaction hiện tại, micro giây từ epoch (`now()` của SQL là giờ bắt đầu transaction, cũng là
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
    observer: Option<&StatementObserver>,
    statement: Statement,
    limit: Duration,
) -> Result<Vec<QueryResult>, Error> {
    let arguments = values(&statement)?;
    let pool = connection.get_sqlite_connection_pool();
    let stop = Arc::new(AtomicBool::new(false));
    // Hạn tính từ lúc gọi: chờ kết nối của pool cũng tính vào trần (pool đầy thì không chờ quá `limit`).
    // `checked_add`: trần quá lớn (`Duration::MAX`) tràn `Instant`; khi đó coi như không có hạn thay vì panic.
    let deadline = Instant::now().checked_add(limit);
    let acquired =
        tokio::time::timeout(limit, pool.acquire()).await.map_err(|_| query_timeout())?;
    let mut guard =
        Guard { connection: Some(acquired.map_err(acquire_error)?), stop: stop.clone() };
    let Some(pooled) = guard.connection.as_mut() else {
        return Err(Error::internal("time-limited read lost its connection"));
    };
    {
        let mut handle = pooled.lock_handle().await.map_err(sqlx_error)?;
        // Trả `false` thì SQLite dừng câu đang chạy (`SQLITE_INTERRUPT`). Kiểm cả cờ `stop`: future bị drop.
        handle.set_progress_handler(SQLITE_OPERATIONS, move || {
            !stop.load(Ordering::Relaxed)
                && deadline.is_none_or(|deadline| Instant::now() < deadline)
        });
    }
    let rows = sqlx::query_with(sqlx::AssertSqlSafe(statement.sql.as_str()), arguments)
        .fetch_all(&mut **pooled)
        .await;
    // Câu này chạy thẳng trên sqlx (cần progress handler trên đúng kết nối), không qua hàm gọi lại của SeaORM: báo
    // cho hàm theo dõi như SeaORM làm — sau khi câu chạy.
    if let Some(observer) = observer {
        observer.saw(&statement.sql);
    }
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

// Không lấy được kết nối của pool: cùng kiểu lỗi SeaORM trả ở mọi câu khác, để hết hạn chờ (trần của câu dài hơn thời gian chờ
// chung của pool) là 503 `database_busy`, không phải lỗi nội bộ.
fn acquire_error(error: sqlx::Error) -> Error {
    match error {
        sqlx::Error::PoolTimedOut => DbErr::ConnectionAcquire(ConnAcquireErr::Timeout).into(),
        sqlx::Error::PoolClosed => {
            DbErr::ConnectionAcquire(ConnAcquireErr::ConnectionClosed).into()
        }
        error => sqlx_error(error),
    }
}

fn sqlx_error(error: sqlx::Error) -> Error {
    Error::from(DbErr::Query(RuntimeErr::SqlxError(Arc::new(error))))
}

// Giá trị của `statement` cho sqlx (cầu `SqlxValues`, như SeaORM dùng bên trong). `u64` quá `i64::MAX` là lỗi ở đây:
// cầu sẽ `unwrap` (panic) khi đổi nó sang `i64`.
fn values(statement: &Statement) -> Result<SqlxValues, Error> {
    let values = statement.values.clone().unwrap_or_else(|| Values(Vec::new()));
    for value in &values.0 {
        if let Value::BigUnsigned(Some(number)) = value
            && i64::try_from(*number).is_err()
        {
            return Err(Error::from(DbErr::Custom(format!(
                "{number} is over the largest value a database integer holds"
            ))));
        }
    }
    Ok(SqlxValues(values))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn so_khong_dau_qua_i64_la_loi_khong_panic() {
        let statement = |value: u64| {
            crate::database::statement(DbBackend::Sqlite, "SELECT ?", vec![value.into()])
        };
        assert!(values(&statement(u64::MAX)).is_err());
        assert!(values(&statement(42)).is_ok());
    }

    // Câu đọc có trần thời gian (SQLite chạy thẳng trên sqlx, Postgres qua transaction chỉ đọc của SeaORM) vẫn được hàm
    // theo dõi câu SQL thấy — như mọi câu khác (đếm câu trong test, bài đo).
    #[tokio::test]
    async fn ham_theo_doi_thay_cau_doc_co_tran() {
        use crate::db::SqlQueries as _;
        autoxide_testkit::TestDatabase::run(async |test| {
            let source = crate::config::ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
            let mut reader = crate::config::ConfigReader::new(&source);
            let config = crate::config::Config::read(&mut reader);
            let (config, _) = reader.finish(config).unwrap();
            let mut database = crate::database::Database::connect(&config.database).await.unwrap();
            let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
            let log = seen.clone();
            database.observe_statements(Arc::new(move |sql: &str| {
                log.lock().unwrap().push(sql.to_owned());
            }));
            let every = crate::db::AllTenants::counted(
                &database,
                "kernel",
                &crate::tenancy::CrossTenant::new("kernel.test", "Test."),
            );
            let rows = every
                .read()
                .sql("SELECT CAST(41 + 1 AS BIGINT) AS answer")
                .within(Duration::from_secs(5))
                .all::<(i64,)>()
                .await
                .unwrap();
            assert_eq!(rows, vec![(42,)]);
            let seen = seen.lock().unwrap();
            assert!(seen.iter().any(|sql| sql.contains("41 + 1")), "{seen:?}");
        })
        .await
        .unwrap();
    }
}
