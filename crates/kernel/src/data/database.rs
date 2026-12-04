//! Database connections: separate READ and WRITE connections.
//!
//! Why they are separate (docs/DECISIONS.md):
//!
//! - **SQLite is single-writer**: only one write statement at a time. The write side therefore uses exactly
//!   ONE connection: writes queue up inside the application instead of fighting over the lock and getting
//!   "database is locked" errors. The read side uses many connections; thanks to WAL, reads are not blocked
//!   by writes.
//! - **Postgres** uses the same calls: the write side is a pool to the main database, the read side is
//!   another pool that can point at a read replica. With a replica, a third read-only pool on the main database
//!   serves the reads that must see the latest commit (`db::Latest`), so they never take a write connection.
//!
//! Read connections are forbidden to write on BOTH databases (SQLite opens read-only; Postgres sets
//! `default_transaction_read_only`). A write through [`Database::read`] fails immediately in tests, on either
//! database, instead of silently working on one side.

use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use sea_orm::sqlx::sqlite::{SqliteJournalMode, SqliteSynchronous};
use sea_orm::{
    AccessMode, ConnectOptions, ConnectionTrait, DatabaseConnection, DatabaseConnectionType,
    DatabaseTransaction, DbErr, IsolationLevel, RuntimeErr, SqliteTransactionMode,
    TransactionOptions, TransactionTrait,
};

use crate::config::{DatabaseBackend, DatabaseConfig, DatabaseUrl};
use crate::error::Error;

// Kết nối thô của SeaORM: kernel dùng nội bộ; ngoài kernel chỉ thấy khi bật feature `unstable` (binary và testkit
// cần SQL viết tay cho backup, doctor, test). Bản dựng mặc định (hợp đồng ổn định) không có chúng: module và hàm nhận
// `Executor` chỉ làm việc với handle của `db`. `macro_rules!`: cùng một hàm, hai mức hiển thị theo feature (Rust không
// có `pub` theo điều kiện). `@` chỉ tách phần thuộc tính khỏi thân hàm cho macro.
macro_rules! raw_access {
    ($(#[$meta:meta])* @ $($item:tt)*) => {
        #[cfg(feature = "unstable")]
        $(#[$meta])*
        pub $($item)*
        #[cfg(not(feature = "unstable"))]
        $(#[$meta])*
        #[allow(dead_code)]
        pub(crate) $($item)*
    };
}

/// Maximum number of runs of [`Database::write_with_retry`] (the first run plus 4 reruns).
pub const RETRY_ATTEMPTS: u32 = 5;

/// Error when opening a database connection.
#[derive(Debug)]
pub struct DatabaseError(String);

impl fmt::Display for DatabaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "database: {}", self.0)
    }
}

impl std::error::Error for DatabaseError {}

/// The connection pools to the database: one for reading, one for writing (and, on Postgres with a read replica, a
/// read-only pool on the main database for reads that must see the latest commit).
///
/// `Clone` is cheap: inside is a reference-counted pointer to the pools, no new connection is opened.
#[derive(Debug, Clone)]
pub struct Database {
    read: DatabaseConnection,
    write: DatabaseConnection,
    // Kết nối thấy mọi commit mà không lấy quyền ghi (`db::Latest`, đọc để chép dữ liệu khách). Không có bản sao
    // đọc: chính pool đọc (`clone` chỉ tăng bộ đếm tham chiếu, cùng pool). Postgres có bản sao đọc
    // (`DATABASE_READ_URL`, có thể trễ): pool riêng trỏ vào database chính, mọi transaction mặc định chỉ đọc như pool
    // đọc — mỗi câu một lượt khứ hồi, không phải bọc `BEGIN` / `SET TRANSACTION READ ONLY` / `COMMIT` trên pool ghi.
    latest: DatabaseConnection,
    backend: DatabaseBackend,
}

impl Database {
    /// Opens the two pools according to `config`. For SQLite: creates the directory and file if missing,
    /// enables WAL and foreign keys.
    pub async fn connect(config: &DatabaseConfig) -> Result<Self, DatabaseError> {
        let backend = config.url.backend();

        if let Some(directory) = config.url.sqlite_path().as_deref().and_then(|path| path.parent())
        {
            // Gọi hệ thống file kiểu đồng bộ trong hàm async: chấp nhận được vì chỉ
            // chạy một lần lúc khởi động, trước khi phục vụ request nào.
            std::fs::create_dir_all(directory).map_err(|error| {
                DatabaseError(format!(
                    "cannot create directory `{}` for the SQLite file: {error}",
                    directory.display()
                ))
            })?;
        }

        // Mở phía ghi TRƯỚC: trên SQLite chính nó tạo file và chuyển file sang WAL;
        // phía đọc (read-only) không làm được hai việc đó.
        let write = open(write_options(config), &config.url).await?;
        let read_url = config.read_url.as_ref().unwrap_or(&config.url);
        let read = open(read_options(config, read_url, "autoxide-read"), read_url).await?;
        let latest = match &config.read_url {
            Some(_) => {
                // Trần như pool ghi khi nhỏ hơn: trước đây các câu này mượn kết nối của pool ghi, nên database chính
                // không phải mở thêm nhiều hơn chừng đó.
                let mut options = read_options(config, &config.url, "autoxide-latest");
                options.max_connections(config.read_connections.min(config.write_connections));
                open(options, &config.url).await?
            }
            None => read.clone(),
        };

        Ok(Database { read, write, latest, backend })
    }

    /// A database that connects nowhere: every query fails. Only for kernel unit tests that need a
    /// [`TenantContext`](crate::tenancy::TenantContext) without running any query.
    #[cfg(test)]
    pub(crate) fn detached() -> Self {
        Database {
            read: DatabaseConnection::default(),
            write: DatabaseConnection::default(),
            latest: DatabaseConnection::default(),
            backend: DatabaseBackend::Sqlite,
        }
    }

    /// Calls `observer` with the SQL of every statement run through the pools (including inside a
    /// transaction), after the statement has run. Used to count SQL statements per request in tests and
    /// benchmarks; do not enable it on a real server.
    ///
    /// Must be called BEFORE cloning `Database` for anyone else: each clone keeps the observer it had when
    /// cloned.
    pub fn observe_statements(&mut self, observer: Arc<dyn Fn(&str) + Send + Sync>) {
        // `move` + clone `Arc`: mỗi pool giữ một con trỏ tới cùng một observer. Hàm gọi lại gắn với từng giá trị
        // `DatabaseConnection` (không với pool): `latest` là bản `clone` của pool đọc thì vẫn phải gắn riêng.
        let read = Arc::clone(&observer);
        self.read.set_metric_callback(move |info| read(&info.statement.sql));
        let latest = Arc::clone(&observer);
        self.latest.set_metric_callback(move |info| latest(&info.statement.sql));
        self.write.set_metric_callback(move |info| observer(&info.statement.sql));
    }

    raw_access! {
        /// Connection for READ statements. A write through this connection is rejected by the database.
        @ fn read(&self) -> &DatabaseConnection {
            &self.read
        }
    }

    /// The most connections the read pool opens (`AUTOXIDE_DATABASE_READ_CONNECTIONS`, or the smaller pool of a
    /// placement). A module that limits its own concurrent reads (public search) keeps below it, so the rest of the
    /// application always finds a free read connection. `0` for a value that holds no pool (never the case for a
    /// database opened with [`Database::connect`]).
    pub fn read_pool_size(&self) -> u32 {
        // sqlx giữ số kết nối tối đa trong tuỳ chọn của pool. So khớp trên `inner` thay vì gọi
        // `get_sqlite_connection_pool()` / `get_postgres_connection_pool()`: hai hàm đó panic khi kết nối không có pool
        // (bản `detached()` dùng trong test). Kiểm loại trước rồi mới gọi: hai nhánh đầu chắc chắn có pool, nhánh còn
        // lại trả 0.
        match &self.read.inner {
            DatabaseConnectionType::SqlxSqlitePoolConnection(_) => {
                self.read.get_sqlite_connection_pool().options().get_max_connections()
            }
            DatabaseConnectionType::SqlxPostgresPoolConnection(_) => {
                self.read.get_postgres_connection_pool().options().get_max_connections()
            }
            _ => 0,
        }
    }

    raw_access! {
        /// Connection for WRITE statements. A single write statement uses this connection directly; several
        /// statements that must succeed or fail together use [`begin_write`](Self::begin_write).
        @ fn write(&self) -> &DatabaseConnection {
            &self.write
        }
    }

    raw_access! {
        /// Opens a write transaction. Call `.commit().await` to record it; a transaction that is
        /// dropped without a commit rolls back automatically.
        ///
        /// Keep the transaction SHORT: no network calls, no password hashing inside it, because on
        /// SQLite every other write is waiting for it.
        ///
        /// On SQLite the transaction opens with `BEGIN IMMEDIATE`: it takes the write permission right
        /// away. The default mode (`DEFERRED`) asks for write permission only at the first write
        /// statement, and if another process has just written by then, the transaction fails midway
        /// instead of waiting.
        @ async fn begin_write(&self) -> Result<DatabaseTransaction, DbErr> {
            let options = TransactionOptions {
                sqlite_transaction_mode: Some(SqliteTransactionMode::Immediate),
                // `..Default::default()`: các trường còn lại lấy giá trị mặc định.
                ..Default::default()
            };
            self.write.begin_with_options(options).await
        }
    }

    /// Reruns the write operation `work` on a TRANSIENT conflict, at most [`RETRY_ATTEMPTS`] times.
    /// `work` opens a transaction itself with [`begin_write`](Self::begin_write), does its work and
    /// commits; an error at any step makes the transaction roll back (dropped without a commit).
    ///
    /// A transient conflict is an error that a rerun may fix: Postgres `40001` (serialization
    /// failure) and `40P01` (deadlock: Postgres cancels one of two transactions waiting on each other); SQLite
    /// busy (`SQLITE_BUSY`, `SQLITE_LOCKED`: another process holds the write permission for longer than
    /// `AUTOXIDE_DATABASE_WAIT_SECONDS`). Every other error, including a business error `work` returns itself,
    /// is returned immediately without a rerun.
    ///
    /// **`work` must tolerate being rerun**: every database change of the previous run was rolled back,
    /// but anything outside the database was not, so do not send mail, call the network or change outside
    /// variables inside `work`; reread everything in the new transaction instead of using values read earlier.
    /// The waits between runs are short, growing, and randomly jittered so the two sides stop colliding.
    ///
    /// ```ignore
    /// // `move` + references: each call of the closure creates a new future borrowing the same data.
    /// let (database, order) = (&self.database, &order);
    /// let paid = database
    ///     .write_with_retry(move || async move {
    ///         let transaction = database.begin_write().await?;
    ///         let paid = pay(&transaction, order).await?;
    ///         transaction.commit().await?;
    ///         Ok(paid)
    ///     })
    ///     .await?;
    /// ```
    pub async fn write_with_retry<T, F, Work>(&self, mut work: F) -> Result<T, Error>
    where
        // `FnMut() -> Work`: closure gọi được nhiều lần, mỗi lần trả một future mới (một lần
        // chạy). Không nhận transaction làm tham số: future mượn transaction thì kiểu của nó phải
        // mang thời gian sống của transaction, và Rust hiện chưa chứng minh được future như vậy
        // là `Send` (handler HTTP và event handler cần `Send`).
        F: FnMut() -> Work,
        Work: Future<Output = Result<T, Error>>,
    {
        let mut attempt = 1;
        loop {
            match work().await {
                Err(error) if attempt < RETRY_ATTEMPTS && is_transient(&error) => {
                    tracing::debug!(attempt, error = %error, "transient write conflict; retrying");
                    metrics::counter!("database_write_retries_total").increment(1);
                    tokio::time::sleep(retry_delay(attempt)).await;
                    attempt += 1;
                }
                outcome => return outcome,
            }
        }
    }

    raw_access! {
        /// Opens a READ-ONLY transaction that sees the database as of one point in time: every read inside
        /// gives the same snapshot, even while other writes run (used for backup and data copy). Postgres:
        /// `REPEATABLE READ READ ONLY`; SQLite (WAL): a plain read transaction
        /// already fixes the snapshot from its first read.
        @ async fn begin_snapshot(&self) -> Result<DatabaseTransaction, DbErr> {
            match self.backend {
                DatabaseBackend::Postgres => {
                    self.read
                        .begin_with_config(
                            Some(IsolationLevel::RepeatableRead),
                            Some(AccessMode::ReadOnly),
                        )
                        .await
                }
                _ => self.read.begin().await,
            }
        }
    }

    // Kết nối luôn thấy mọi thay đổi đã commit, chỉ đọc (database từ chối câu ghi), không bao giờ lấy từ pool ghi:
    // handle `db::Latest`, đọc dữ liệu khách để chép. SQLite: pool đọc (cùng file, WAL; không đụng kết nối ghi duy
    // nhất). Postgres không có bản sao đọc: pool đọc trỏ vào chính database chính. Postgres có bản sao đọc: pool
    // `latest` trên database chính (bản sao có thể trễ).
    pub(crate) fn fresh_connection(&self) -> &DatabaseConnection {
        &self.latest
    }

    // Như `begin_snapshot`, trên `fresh_connection`: thấy mọi thay đổi đã commit, chỉ đọc (Postgres `REPEATABLE READ
    // READ ONLY`), mở được trong lúc một transaction ghi của cùng database đang mở.
    pub(crate) async fn begin_fresh_snapshot(&self) -> Result<DatabaseTransaction, DbErr> {
        match self.backend {
            DatabaseBackend::Postgres => {
                self.fresh_connection()
                    .begin_with_config(
                        Some(IsolationLevel::RepeatableRead),
                        Some(AccessMode::ReadOnly),
                    )
                    .await
            }
            _ => self.read.begin().await,
        }
    }

    /// Whether the database in use is SQLite or Postgres.
    pub fn backend(&self) -> DatabaseBackend {
        self.backend
    }

    /// Checks that both sides still answer. Used for health checks.
    pub async fn ping(&self) -> Result<(), Error> {
        self.write.ping().await?;
        self.latest.ping().await?;
        Ok(self.read.ping().await?)
    }

    /// The version of the database server, as the database reports it: PostgreSQL's `server_version_num`
    /// (`160004` for 16.4) or SQLite's `sqlite_version()` (`3.54.1`). Used by `autoxide doctor` to compare with
    /// the supported versions.
    pub async fn server_version(&self) -> Result<String, Error> {
        let sql = match self.backend {
            DatabaseBackend::Postgres => "SELECT current_setting('server_version_num') AS version",
            DatabaseBackend::Sqlite => "SELECT sqlite_version() AS version",
        };
        let backend = self.read.get_database_backend();
        let row = self.read.query_one_raw(crate::database::statement(backend, sql, [])).await?;
        let row = row.ok_or_else(|| DbErr::RecordNotFound("the database version".to_owned()))?;
        Ok(row.try_get("", "version")?)
    }

    /// Whether the SQLite library in use was compiled with `option` (a name from `PRAGMA compile_options`, without
    /// the `SQLITE_` prefix, such as `ENABLE_QPSG`). `None` on PostgreSQL. Used by `autoxide doctor` to check how
    /// the bundled SQLite was built.
    pub async fn sqlite_compile_option(&self, option: &str) -> Result<Option<bool>, Error> {
        if self.backend != DatabaseBackend::Sqlite {
            return Ok(None);
        }
        let sql = "SELECT sqlite_compileoption_used(?) AS used";
        let backend = self.read.get_database_backend();
        let row = self.read.query_one_raw(statement(backend, sql, [option.into()])).await?;
        let used: i32 = match row {
            Some(row) => row.try_get("", "used")?,
            None => 0,
        };
        Ok(Some(used == 1))
    }

    /// Closes the pools and waits for the connections to close fully. Call on graceful shutdown.
    pub async fn close(self) -> Result<(), Error> {
        // Đóng phía đọc trước: trên SQLite, kết nối ĐÓNG CUỐI CÙNG là kết nối gộp
        // file WAL vào file chính, và việc đó cần quyền ghi. `latest` là bản clone của pool đọc khi không có bản sao
        // đọc: đóng lần hai một pool đã đóng không làm gì.
        self.read.close().await?;
        self.latest.close().await?;
        Ok(self.write.close().await?)
    }
}

/// Whether `error` is a transient conflict where rerunning the transaction may succeed (see
/// [`Database::write_with_retry`]). Walks the cause chain looking for the database's error.
pub fn is_transient(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut current = Some(error);
    while let Some(error) = current {
        if let Some(code) = error.downcast_ref::<DbErr>().and_then(database_code) {
            return is_transient_code(&code);
        }
        current = error.source();
    }
    false
}

/// The database error code (Postgres SQLSTATE, SQLite result code) in `error`, if any.
pub(crate) fn database_code(error: &DbErr) -> Option<String> {
    let runtime = match error {
        DbErr::Conn(runtime) | DbErr::Exec(runtime) | DbErr::Query(runtime) => runtime,
        _ => return None,
    };
    match runtime {
        RuntimeErr::SqlxError(sqlx) => sqlx
            .as_database_error()
            .and_then(|database| database.code())
            .map(|code| code.into_owned()),
        _ => None,
    }
}

fn is_transient_code(code: &str) -> bool {
    match code {
        // Postgres: serialization_failure, deadlock_detected.
        "40001" | "40P01" => true,
        // SQLite: mã kết quả mở rộng; byte thấp là mã chính — 5 SQLITE_BUSY (cả BUSY_RECOVERY,
        // BUSY_SNAPSHOT, BUSY_TIMEOUT), 6 SQLITE_LOCKED.
        _ => code.parse::<u32>().is_ok_and(|code| matches!(code & 0xff, 5 | 6)),
    }
}

/// Wait before run number `attempt + 1`: 10 ms, 20 ms, 40 ms, 80 ms... plus a random jitter up to the same
/// amount, so two transactions that just collided do not rerun at the same moment.
fn retry_delay(attempt: u32) -> Duration {
    let base = 10u64 << attempt.saturating_sub(1).min(6);
    let mut byte = [0u8; 1];
    let jitter = match getrandom::fill(&mut byte) {
        Ok(()) => base * u64::from(byte[0]) / 255,
        Err(_) => 0,
    };
    Duration::from_millis(base + jitter)
}

async fn open(
    options: ConnectOptions,
    url: &DatabaseUrl,
) -> Result<DatabaseConnection, DatabaseError> {
    match sea_orm::Database::connect(options).await {
        Ok(connection) => Ok(connection),
        Err(error) => {
            // Thông báo dùng URL đã che mật khẩu; lỗi của driver không chứa mật khẩu.
            let text = error.to_string();
            let mut message =
                format!("cannot connect to `{}`: {}", url.redacted(), without_server_line(&text));
            if let Some(hint) = missing_database_hint(url, &text) {
                message.push_str(&format!(" ({hint})"));
            }
            // Sai cổng hay máy chưa chạy thì driver chỉ báo "pool timed out" sau chục giây, giấu nguyên nhân thật
            // ("connection refused"): thử mở TCP một lần để nói nguyên nhân gốc.
            if let Some(cause) = tcp_cause(url).await {
                message.push_str(&format!(" (root cause: {cause})"));
            }
            Err(DatabaseError(message))
        }
    }
}

/// Whether the SQLite file at `path` exists and holds no table at all (a freshly created, never migrated
/// database). Opens it read-only and asks SQLite itself (`sqlite_master`), so rows still sitting in the `-wal`
/// file count: the size of the main file says nothing in WAL mode. Any doubt (cannot open, cannot read) answers
/// `false`: callers use this to decide whether deleting the file is safe, so "unknown" must mean "keep".
pub async fn sqlite_file_has_no_tables(path: &std::path::Path) -> bool {
    use sea_orm::sqlx::{ConnectOptions as _, Connection as _};
    let options = sea_orm::sqlx::sqlite::SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .create_if_missing(false)
        .disable_statement_logging();
    let Ok(mut connection) = options.connect().await else { return false };
    let count = sea_orm::sqlx::query_scalar::<_, i64>("SELECT count(*) FROM sqlite_master")
        .fetch_one(&mut connection)
        .await;
    let _ = connection.close().await;
    matches!(count, Ok(0))
}

// Postgres ghi vào lỗi dòng mã nguồn của chính nó ("... does not exist at line 1021"): vô nghĩa với người dùng.
fn without_server_line(text: &str) -> &str {
    match text.rsplit_once(" at line ") {
        Some((head, line))
            if !line.is_empty() && line.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            head
        }
        _ => text,
    }
}

// Database chưa tạo là lỗi đầu tiên của người cài Postgres: nói rõ và đưa lệnh tạo. `None` khi lỗi là chuyện khác.
fn missing_database_hint(url: &DatabaseUrl, error: &str) -> Option<String> {
    if url.backend() != DatabaseBackend::Postgres || !error.contains("does not exist") {
        return None;
    }
    let parsed = url::Url::parse(url.expose()).ok()?;
    let name = parsed.path().trim_start_matches('/');
    if name.is_empty() || !error.contains(&format!("database \"{name}\" does not exist")) {
        return None;
    }
    Some(format!(
        "the database `{name}` does not exist on that server: create it first, for example \
         `createdb {name}` or `psql -c 'CREATE DATABASE {name}'`, then run again"
    ))
}

// Nếu không mở được kết nối TCP tới máy chủ trong URL PostgreSQL thì trả lý do (đã nói máy và cổng); ngược lại `None`.
async fn tcp_cause(url: &DatabaseUrl) -> Option<String> {
    if url.backend() != DatabaseBackend::Postgres {
        return None;
    }
    let (host, port) = probe_target(url.expose())?;
    let attempt = tokio::time::timeout(
        Duration::from_secs(3),
        tokio::net::TcpStream::connect((host.as_str(), port)),
    )
    .await;
    match attempt {
        Ok(Ok(_)) => None,
        Ok(Err(error)) => Some(format!("cannot reach {host}:{port}: {error}")),
        Err(_) => Some(format!("no answer from {host}:{port} within 3 seconds")),
    }
}

// Máy và cổng để thăm dò TCP, hoặc `None` khi URL không nói rõ một đích TCP: host là unix socket (`/var/run/...`,
// hay `%2F...` mã hoá), hay query `host`/`hostaddr`/`port` đổi đích thật của driver. Thăm dò sai đích thì "nguyên nhân
// gốc" bịa ra còn tệ hơn không có.
fn probe_target(url: &str) -> Option<(String, u16)> {
    let parsed = url::Url::parse(url).ok()?;
    if parsed.query_pairs().any(|(key, _)| matches!(key.as_ref(), "host" | "hostaddr" | "port")) {
        return None;
    }
    let host = match parsed.host()? {
        // `Ipv6` đã có dạng không ngoặc vuông khi in; `host_str()` thì giữ `[::1]`, mà tra DNS thì hỏng.
        url::Host::Ipv4(address) => address.to_string(),
        url::Host::Ipv6(address) => address.to_string(),
        url::Host::Domain(name) => {
            let lower = name.to_ascii_lowercase();
            if name.starts_with('/') || lower.starts_with("%2f") || name.is_empty() {
                return None;
            }
            name.to_owned()
        }
    };
    Some((host, parsed.port().unwrap_or(5432)))
}

/// A dedicated connection to the main database, outside the two pools: the migration lock on Postgres
/// (the migration lock of the binary) keeps its transaction open for the whole migration
/// without taking a connection from the write pool.
pub(crate) async fn dedicated_connection(
    config: &DatabaseConfig,
) -> Result<DatabaseConnection, DatabaseError> {
    let mut options = base_options(config, &config.url);
    options.max_connections(1).min_connections(1);
    open(options, &config.url).await
}

/// A pooled connection idle at least this long is pinged before it is handed out; busier ones are not.
const IDLE_BEFORE_PING: Duration = Duration::from_secs(30);

/// The part shared by both sides.
fn base_options(config: &DatabaseConfig, url: &DatabaseUrl) -> ConnectOptions {
    let mut options = ConnectOptions::new(url.expose().to_owned());
    options
        .acquire_timeout(config.wait)
        // Chỉ thử ("ping") kết nối đã nằm rảnh trong pool lâu — loại bị máy chủ, proxy hay tường lửa cắt khi
        // rảnh. Mặc định của sqlx thử ở MỌI lần lấy kết nối: thêm một vòng hỏi-đáp với database cho mỗi câu
        // (đo: Postgres +13% request/s khi bỏ ping kết nối đang nóng).
        .test_before_acquire_if_idle_for(IDLE_BEFORE_PING)
        // Log câu lệnh SQL do mục "Log, metrics, tracing" của lộ trình quyết định;
        // mặc định của thư viện là in mọi câu lệnh ở mức INFO.
        .sqlx_logging(false);
    options
}

/// Number of rows each SQLite index reads when gathering statistics (`PRAGMA analysis_limit`): the level SQLite
/// recommends, enough for the planner, a few hundred milliseconds even for tables with millions of rows.
const ANALYSIS_LIMIT: u32 = 400;

fn write_options(config: &DatabaseConfig) -> ConnectOptions {
    let mut options = base_options(config, &config.url);
    let wait = config.wait;
    match config.url.backend() {
        DatabaseBackend::Sqlite => {
            options
                // Đúng một kết nối ghi, giữ mở suốt đời tiến trình.
                .max_connections(1)
                .min_connections(1)
                .map_sqlx_sqlite_opts(move |sqlite| {
                    sqlite
                        .create_if_missing(true)
                        // WAL: đọc và ghi không chặn nhau. Chế độ này được lưu
                        // trong file nên kết nối đọc tự thấy.
                        .journal_mode(SqliteJournalMode::Wal)
                        // NORMAL là mức khuyến nghị cho WAL: an toàn trước việc
                        // ứng dụng sập; mất điện có thể mất vài transaction cuối
                        // nhưng không hỏng file.
                        .synchronous(SqliteSynchronous::Normal)
                        // SQLite KHÔNG kiểm foreign key nếu không bật, mỗi kết nối.
                        .foreign_keys(true)
                        // Chờ lock của tiến trình khác (vd api và worker chạy riêng)
                        // thay vì báo lỗi ngay.
                        .busy_timeout(wait)
                        // Thống kê cho bộ lập kế hoạch truy vấn (bước 39):
                        // không có `sqlite_stat1` thì SQLite có thể chọn sai index — trên 1 triệu
                        // bình luận, luồng bình luận quét theo `(tenant_id, id)` mất 0,4 s thay vì
                        // 0,4 ms. Postgres tự `ANALYZE` (autovacuum); SQLite thì không. `optimize`
                        // với cờ 0x10002 lúc mở kết nối ghi: xét MỌI bảng, chỉ phân tích bảng cần,
                        // mỗi index đọc tối đa `analysis_limit` dòng nên nhanh cả khi bảng lớn.
                        // Đóng kết nối thì chạy lại (theo thay đổi từ lúc mở).
                        .analysis_limit(ANALYSIS_LIMIT)
                        .pragma("optimize", "0x10002")
                        .optimize_on_close(true, ANALYSIS_LIMIT)
                });
        }
        DatabaseBackend::Postgres => {
            options
                .max_connections(config.write_connections)
                .map_sqlx_postgres_opts(|postgres| postgres.application_name("autoxide"));
        }
    }
    options
}

// Pool chỉ đọc trên `url`: pool đọc (`autoxide-read`, có thể là bản sao đọc), hay pool đọc bản mới nhất trên
// database chính khi có bản sao (`autoxide-latest`). `application_name` giúp nhận ra pool trong `pg_stat_activity`.
fn read_options(
    config: &DatabaseConfig,
    url: &DatabaseUrl,
    application_name: &'static str,
) -> ConnectOptions {
    let mut options = base_options(config, url);
    options.max_connections(config.read_connections);
    let wait = config.wait;
    match url.backend() {
        DatabaseBackend::Sqlite => {
            options.map_sqlx_sqlite_opts(move |sqlite| {
                sqlite.read_only(true).foreign_keys(true).busy_timeout(wait)
            });
        }
        DatabaseBackend::Postgres => {
            options.map_sqlx_postgres_opts(move |postgres| {
                postgres
                    .application_name(application_name)
                    // Mọi transaction trên kết nối này mặc định chỉ đọc.
                    .options([("default_transaction_read_only", "on")])
            });
        }
    }
    options
}

#[cfg(test)]
mod tests {
    use super::*;

    // Bản không có pool (dùng trong test của kernel) trả 0, không panic như `get_sqlite_connection_pool()`.
    #[test]
    fn database_khong_pool_co_co_pool_doc_bang_khong() {
        assert_eq!(Database::detached().read_pool_size(), 0);
    }

    // Cổng 1 không có ai nghe: nguyên nhân gốc là "không tới được", không phải "pool timed out" chung chung.
    #[tokio::test]
    async fn postgres_sai_cong_noi_nguyen_nhan_goc() {
        let url: DatabaseUrl = "postgres://u:p@127.0.0.1:1/db".parse().unwrap();
        let cause = tcp_cause(&url).await.unwrap();
        assert!(cause.contains("127.0.0.1:1"), "{cause}");
        let sqlite: DatabaseUrl = "sqlite://data/x.sqlite".parse().unwrap();
        assert_eq!(tcp_cause(&sqlite).await, None);
    }

    // SQLite tự nói tệp có bảng hay không; tệp không tồn tại hay không đọc được thì coi là "không chắc" (giữ).
    #[tokio::test]
    async fn tep_sqlite_co_bang_hay_khong_do_sqlite_tra_loi() {
        let dir = std::env::temp_dir().join(format!("autoxide-notables-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("x.sqlite");
        assert!(!sqlite_file_has_no_tables(&file).await, "tệp không tồn tại: không chắc");
        let url = format!("sqlite://{}", file.display());
        let source = crate::config::ConfigSource::from_pairs([("DATABASE_URL", url.as_str())]);
        let mut reader = crate::config::ConfigReader::new(&source);
        let config = DatabaseConfig::read(&mut reader);
        let (config, _) = reader.finish(config).unwrap();
        let database = Database::connect(&config).await.unwrap();
        assert!(sqlite_file_has_no_tables(&file).await, "mới tạo, chưa có bảng");
        sea_orm::ConnectionTrait::execute_unprepared(
            database.write(),
            "CREATE TABLE t (id INTEGER)",
        )
        .await
        .unwrap();
        // Kết nối còn mở nên bảng có thể còn trong `-wal`: vẫn phải thấy.
        assert!(!sqlite_file_has_no_tables(&file).await, "đã có bảng");
        database.close().await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn database_chua_tao_duoc_noi_ro_va_chi_cach_tao() {
        let url: DatabaseUrl = "postgres://u:p@127.0.0.1:5432/shop".parse().unwrap();
        let raw = "Connection Error: error returned from database: database \"shop\" does not exist at line 1021";
        assert_eq!(
            without_server_line(raw),
            "Connection Error: error returned from database: database \"shop\" does not exist"
        );
        let hint = missing_database_hint(&url, raw).unwrap();
        assert!(hint.contains("`shop` does not exist") && hint.contains("createdb shop"), "{hint}");
        // Lỗi khác, hay tên database khác với URL: không gợi ý bừa.
        assert_eq!(missing_database_hint(&url, "password authentication failed"), None);
        assert_eq!(missing_database_hint(&url, "database \"other\" does not exist"), None);
        let sqlite: DatabaseUrl = "sqlite://data/x.sqlite".parse().unwrap();
        assert_eq!(missing_database_hint(&sqlite, raw), None);
        assert_eq!(without_server_line("failed at line two"), "failed at line two");
    }

    #[test]
    fn dich_tham_do_chi_khi_url_noi_ro_mot_dich_tcp() {
        let target = |url: &str| probe_target(url);
        assert_eq!(target("postgres://u:p@db.example:6543/x"), Some(("db.example".into(), 6543)));
        assert_eq!(target("postgres://u:p@db.example/x"), Some(("db.example".into(), 5432)));
        assert_eq!(target("postgres://u:p@[::1]:5433/x"), Some(("::1".into(), 5433)));
        assert_eq!(target("postgres://u:p@%2Fvar%2Frun%2Fpostgresql/x"), None);
        assert_eq!(target("postgres://u@/x?host=/var/run/postgresql"), None);
        assert_eq!(target("postgres://u@db.example/x?hostaddr=10.0.0.1"), None);
        assert_eq!(target("postgres://u@db.example/x?port=6000"), None);
    }

    #[test]
    fn ma_loi_tam_thoi() {
        for code in ["40001", "40P01", "5", "6", "261", "517", "773", "262"] {
            assert!(is_transient_code(code), "{code}");
        }
        for code in ["23505", "23503", "42P01", "19", "2067", "1555", "", "abc"] {
            assert!(!is_transient_code(code), "{code}");
        }
        let plain = Error::conflict("notes.title_taken", "taken");
        assert!(!is_transient(&plain));
    }

    #[test]
    fn thoi_gian_cho_tang_dan() {
        for attempt in 1..RETRY_ATTEMPTS {
            let base = 10u64 << (attempt - 1);
            let delay = retry_delay(attempt).as_millis() as u64;
            assert!((base..=2 * base).contains(&delay), "{attempt}: {delay}");
        }
    }
}

raw_access! {
    /// A hand-written SQL statement with parameters: use it INSTEAD OF `sea_orm::Statement::from_sql_and_values`
    /// (`cargo xtask check` rejects the old way, rule `raw-statement`).
    ///
    /// Why: the kernel's time values (`Timestamp`, `Date`) reach the driver as a string with a type name
    /// (`timestamptz`, `date`); SQLite needs exactly the string we wrote. The SeaORM / sea-query builder
    /// inserts the type name into Postgres statements itself (`$1::"timestamptz"`); for a hand-written
    /// statement nobody does, and Postgres receives a string and rejects it (error 42804). This function
    /// inserts it exactly as the builder does: each parameter that carries a type name turns `$n` into
    /// `$n::"<type>"` (Postgres only; SQLite is left unchanged). Do not write `CAST(? AS timestamptz)`
    /// yourself: SQLite reads an unknown type as a number.
    ///
    /// Write Postgres statements with `$1`, `$2`... as usual; a `$n` string inside a `'…'` literal is rewritten
    /// too, so do not write `$` in a literal of a statement that has time parameters.
    @ fn statement<I>(
        backend: sea_orm::DbBackend,
        sql: impl Into<String>,
        values: I,
    ) -> sea_orm::Statement
    where
        I: IntoIterator<Item = sea_orm::Value>,
    {
        let values: Vec<sea_orm::Value> = values.into_iter().collect();
        let mut sql: String = sql.into();
        if backend == sea_orm::DbBackend::Postgres {
            for (index, value) in values.iter().enumerate() {
                let type_name = match value {
                    sea_orm::Value::Enum(sea_orm::sea_query::OptionEnum::Some(inner)) => {
                        inner.type_name.to_string()
                    }
                    sea_orm::Value::Enum(sea_orm::sea_query::OptionEnum::None(type_name)) => {
                        type_name.to_string()
                    }
                    _ => continue,
                };
                sql = cast_placeholder(&sql, index + 1, &type_name);
            }
        }
        sea_orm::Statement::from_sql_and_values(backend, sql, values)
    }
}

/// Appends `::"<type_name>"` after each standalone `$<number>` (not the `$1` in `$10`, with no `::` already
/// following).
fn cast_placeholder(sql: &str, number: usize, type_name: &str) -> String {
    let placeholder = format!("${number}");
    let mut out = String::with_capacity(sql.len() + 16);
    let mut rest = sql;
    while let Some(position) = rest.find(&placeholder) {
        let after = &rest[position + placeholder.len()..];
        out.push_str(&rest[..position + placeholder.len()]);
        let standalone = !after.starts_with(|c: char| c.is_ascii_digit());
        if standalone && !after.starts_with("::") {
            out.push_str("::\"");
            out.push_str(type_name);
            out.push('"');
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod statement_tests {
    use super::{cast_placeholder, statement};
    use crate::time::{Date, Timestamp};
    use sea_orm::DbBackend;

    #[test]
    fn chen_ten_kieu_dung_cho_tham_so_postgres() {
        assert_eq!(
            cast_placeholder("a = $1 AND b = $10", 1, "date"),
            "a = $1::\"date\" AND b = $10"
        );
        assert_eq!(cast_placeholder("a = $1::text", 1, "date"), "a = $1::text", "đã có kiểu: giữ");
        let at = Timestamp::UNIX_EPOCH;
        let day = Date::new(2026, 11, 21).unwrap();
        let sql = "UPDATE t SET at = $1, day = $2, n = $3 WHERE id = $4";
        let values = || [at.into(), day.into(), 1_i64.into(), None::<Timestamp>.into()];
        assert_eq!(
            statement(DbBackend::Postgres, sql, values()).sql,
            "UPDATE t SET at = $1::\"timestamptz\", day = $2::\"date\", n = $3 WHERE id = $4::\"timestamptz\""
        );
        assert_eq!(statement(DbBackend::Sqlite, sql, values()).sql, sql, "SQLite giữ nguyên");
    }
}
