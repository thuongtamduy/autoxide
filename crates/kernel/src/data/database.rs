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
//! `default_transaction_read_only`). A write through the read pool fails immediately in tests, on either
//! database, instead of silently working on one side.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use sea_orm::{
    AccessMode, ConnectionTrait, DatabaseConnection, DatabaseConnectionType, DatabaseTransaction,
    DbErr, IsolationLevel, RuntimeErr, SqliteTransactionMode, TransactionOptions, TransactionTrait,
};

#[cfg(test)]
use crate::config::DatabaseUrl;
use crate::config::{DatabaseBackend, DatabaseConfig};
use crate::error::Error;

pub(crate) mod commits;
pub(crate) mod connect;
pub(crate) mod error;
pub(crate) mod observe;
pub(crate) use commits::{Commits, commit};
pub(crate) use connect::dedicated_connection;
use connect::{gather_statistics, open, read_options, write_options};
#[cfg(test)]
use connect::{missing_database_hint, probe_target, refused_cause, tcp_cause, without_server_line};
pub(crate) use observe::StatementObserver;
pub(crate) use observe::carry_statement_scope;
// Lỗi mở database, kiểm file SQLite trống, đếm câu SQL theo phạm vi: hạng nội bộ (`host::database`) — chỉ binary và
// testkit dùng.
pub(crate) use error::DatabaseError;

// Kết nối thô của SeaORM: kernel dùng nội bộ; ngoài kernel chỉ thấy khi bật feature `host` (binary qua `autoxide-host`,
// testkit qua `testing`) để backup, doctor, test viết SQL tay. Module — kể cả bật `unstable` — không thấy chúng: module
// làm việc với handle của `db`. `#[unstable_pub(feature = "host")]` sinh hai bản cùng thân: `pub` khi bật feature,
// `pub(crate)` khi tắt (Rust không có `pub` theo điều kiện).

/// Maximum number of runs of [`Database::write_with_retry`] (the first run plus 4 reruns).
pub(crate) const RETRY_ATTEMPTS: u32 = 5;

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
    // Có bản sao đọc riêng (`DATABASE_READ_URL`): `read` trỏ vào máy khác với `write`. Health check hỏi bản sao riêng,
    // không gộp vào `ping`: bản sao hỏng không làm cả đàn instance ngừng nhận request.
    replica: bool,
    backend: DatabaseBackend,
    // Số riêng của lần mở này trong tiến trình (mọi bản `clone` giữ cùng số): bộ nhớ trong tiến trình theo database
    // (trạng thái kết nối đối tác vừa ghi) phân biệt hai database có cùng mã khách — test mở nhiều database, mỗi cái
    // một khách mặc định cùng ID.
    instance: u64,
    // Hàm `observe_statements` gắn vào; giữ thêm ở đây cho câu chạy thẳng trên sqlx (đọc có trần thời gian của SQLite,
    // `db::bounded`), không qua hàm gọi lại của SeaORM.
    observer: Option<StatementObserver>,
    // Lệnh mà bản sao này làm việc cho (`counting`); `None`: theo task hiện tại.
    commits: Option<Commits>,
    // Chỉ cho test (feature `testing`): pool đọc thay thế, trỏ vào bản chụp đứng yên của database — mô phỏng bản sao
    // đọc trễ (`autoxide_testkit::TestDatabase::freeze_reads`). Dùng chung giữa mọi bản `clone` (cùng `Arc`), nên đặt
    // sau khi ứng dụng đã dựng vẫn áp cho mọi service đang giữ bản sao của `Database`.
    #[cfg(feature = "testing")]
    frozen: Arc<std::sync::OnceLock<DatabaseConnection>>,
    // Chỉ cho test: việc nào (`observe::in_statement_scope`) đã xin ghi. SQLite chỉ có một bên ghi và không cho hỏi ai đang chờ
    // nó; test cần biết "lệnh kia đã tới chỗ chờ" mà không đoán bằng thời gian (`autoxide_testkit::TestDatabase::while_held`).
    #[cfg(feature = "testing")]
    writers: Arc<std::sync::Mutex<std::collections::BTreeSet<u64>>>,
}

impl Database {
    /// Opens the two pools according to `config`. For SQLite: creates the directory and file if missing,
    /// enables WAL and foreign keys. Only the binary and the test kit open databases (feature `host`); a module
    /// receives its handles from the kernel.
    #[autoxide_macros::unstable_pub(feature = "host")]
    pub async fn connect(config: &DatabaseConfig) -> Result<Self, DatabaseError> {
        let backend = config.url.backend();

        connect::create_sqlite_directory(&config.url)?;

        // Mở phía ghi TRƯỚC: trên SQLite chính nó tạo file và chuyển file sang WAL;
        // phía đọc (read-only) không làm được hai việc đó.
        let write = open(write_options(config), &config.url).await?;
        gather_statistics(&write, config).await?;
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

        Ok(Database {
            read,
            write,
            latest,
            replica: config.read_url.is_some(),
            backend,
            instance: next_instance(),
            observer: None,
            commits: None,
            #[cfg(feature = "testing")]
            frozen: Arc::default(),
            #[cfg(feature = "testing")]
            writers: Arc::default(),
        })
    }

    /// A database that connects nowhere: every query fails. Only for kernel unit tests that need a
    /// [`TenantContext`](crate::tenancy::TenantContext) without running any query.
    #[cfg(test)]
    pub(crate) fn detached() -> Self {
        Database {
            read: DatabaseConnection::default(),
            write: DatabaseConnection::default(),
            latest: DatabaseConnection::default(),
            replica: false,
            backend: DatabaseBackend::Sqlite,
            instance: next_instance(),
            observer: None,
            commits: None,
            #[cfg(feature = "testing")]
            frozen: Arc::default(),
            #[cfg(feature = "testing")]
            writers: Arc::default(),
        }
    }

    /// Calls `observer` with the SQL of every statement run through the pools (including inside a
    /// transaction), after the statement has run. Used to count SQL statements per request in tests and
    /// benchmarks; do not enable it on a real server.
    ///
    /// Must be called BEFORE cloning `Database` for anyone else: each clone keeps the observer it had when
    /// cloned.
    #[autoxide_macros::unstable_pub(feature = "host")]
    pub fn observe_statements(&mut self, observer: Arc<dyn Fn(&str) + Send + Sync>) {
        // `move` + clone `Arc`: mỗi pool giữ một con trỏ tới cùng một observer. Hàm gọi lại gắn với từng giá trị
        // `DatabaseConnection` (không với pool): `latest` là bản `clone` của pool đọc thì vẫn phải gắn riêng.
        let read = Arc::clone(&observer);
        self.read.set_metric_callback(move |info| read(&info.statement.sql));
        let latest = Arc::clone(&observer);
        self.latest.set_metric_callback(move |info| latest(&info.statement.sql));
        let write = Arc::clone(&observer);
        self.write.set_metric_callback(move |info| write(&info.statement.sql));
        self.observer = Some(StatementObserver(observer));
    }

    /// Which opening of a database this is, unique within the process and shared by every clone: lets in-process
    /// memory keyed by database tell apart two databases holding the same tenant ID.
    pub(crate) fn instance(&self) -> u64 {
        self.instance
    }

    // Hàm theo dõi câu SQL, nếu có: cho câu chạy thẳng trên sqlx (`db::bounded`).
    pub(crate) fn statement_observer(&self) -> Option<&StatementObserver> {
        self.observer.as_ref()
    }

    // Chỉ cho test: ghi nhận việc đang chạy xin ghi (`writers`). Việc nền ở task khác không thuộc phạm vi nào nên không lẫn vào.
    #[cfg(feature = "testing")]
    fn asked_by_scope(&self) {
        if let Some(scope) = observe::statement_scope() {
            self.writers.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(scope);
        }
    }

    #[cfg(feature = "testing")]
    pub(crate) fn asked_to_write(&self, scope: u64) -> bool {
        self.writers.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains(&scope)
    }

    // Chỉ cho test: từ giờ `read()` (và mọi handle đọc, snapshot trên pool đọc) đọc database ở `url` — bản chụp đứng
    // yên do test kit dựng —, còn ghi, `read_latest()` và `fresh_connection()` vẫn ở database chính: đúng như một bản
    // sao đọc ngừng nhận dữ liệu. Chỉ đặt được một lần.
    #[cfg(feature = "testing")]
    pub(crate) async fn serve_reads_from(&self, url: &str) -> Result<(), DatabaseError> {
        let mut options = sea_orm::ConnectOptions::new(url.to_owned());
        // Cùng cỡ pool đọc thật: module tự giới hạn đọc đồng thời theo `read_pool_size`.
        options.max_connections(self.read_pool_size().max(1)).sqlx_logging(false);
        match self.backend {
            DatabaseBackend::Sqlite => {
                options.map_sqlx_sqlite_opts(|sqlite| sqlite.read_only(true));
            }
            DatabaseBackend::Postgres => {
                options.map_sqlx_postgres_opts(|postgres| {
                    postgres.options([("default_transaction_read_only", "on")])
                });
            }
        }
        let mut frozen = sea_orm::Database::connect(options)
            .await
            .map_err(|error| DatabaseError(format!("frozen read copy: {error}")))?;
        // Câu trên bản chụp vẫn tới hàm theo dõi câu SQL (test đếm câu mỗi request).
        if let Some(observer) = &self.observer {
            let observer = Arc::clone(&observer.0);
            frozen.set_metric_callback(move |info| observer(&info.statement.sql));
        }
        self.frozen
            .set(frozen)
            .map_err(|_| DatabaseError("the reads of this database are already frozen".to_owned()))
    }

    /// Connection for READ statements. A write through this connection is rejected by the database.
    #[autoxide_macros::unstable_pub(feature = "host")]
    pub fn read(&self) -> &DatabaseConnection {
        #[cfg(feature = "testing")]
        if let Some(frozen) = self.frozen.get() {
            return frozen;
        }
        &self.read
    }

    /// The most connections the read pool opens (`AUTOXIDE_DATABASE_READ_CONNECTIONS`). A module that limits its own concurrent reads (public search) keeps below it, so the rest of the
    /// application always finds a free read connection. `0` for a value that holds no pool (never the case for a
    /// database opened with [`Database::connect`]).
    #[autoxide_macros::unstable_pub(feature = "host")]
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

    /// Connection for WRITE statements. A single write statement uses this connection directly; several
    /// statements that must succeed or fail together use [`begin_write`](Self::begin_write).
    #[autoxide_macros::unstable_pub(feature = "host")]
    pub fn write(&self) -> &DatabaseConnection {
        #[cfg(feature = "testing")]
        self.asked_by_scope();
        &self.write
    }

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
    #[autoxide_macros::unstable_pub(feature = "host")]
    pub async fn begin_write(&self) -> Result<DatabaseTransaction, DbErr> {
        #[cfg(feature = "testing")]
        self.asked_by_scope();
        begin_immediate(&self.write).await
    }

    /// Reruns the write operation `work` on a TRANSIENT conflict, at most `RETRY_ATTEMPTS` times.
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
    #[autoxide_macros::unstable_pub(feature = "host")]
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

    /// Opens a READ-ONLY transaction that sees the database as of one point in time: every read inside
    /// gives the same snapshot, even while other writes run (consistent reports). It runs on the read pool:
    /// on PostgreSQL with `DATABASE_READ_URL` that is the replica, which may lag behind the latest commit.
    /// Postgres: `REPEATABLE READ READ ONLY`; SQLite (WAL): a plain read transaction already fixes the
    /// snapshot from its first read.
    #[autoxide_macros::unstable_pub(feature = "host")]
    pub async fn begin_snapshot(&self) -> Result<DatabaseTransaction, DbErr> {
        let snapshot = begin_read_only(self.read(), Some(IsolationLevel::RepeatableRead)).await?;
        // Snapshot dành cho việc đọc dài (báo cáo, kiểm chuỗi băm, backup): không theo trần thời gian câu.
        unbounded(&snapshot).await?;
        Ok(snapshot)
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
        let snapshot =
            begin_read_only(self.fresh_connection(), Some(IsolationLevel::RepeatableRead)).await?;
        unbounded(&snapshot).await?;
        Ok(snapshot)
    }

    /// Whether the database in use is SQLite or Postgres.
    pub fn backend(&self) -> DatabaseBackend {
        self.backend
    }

    /// Checks that the main database still answers (its write pool and its read-only pool). Used for the readiness
    /// check. A separate read replica is NOT part of it: see [`ping_read_replica`](Self::ping_read_replica).
    #[autoxide_macros::unstable_pub(feature = "host")]
    pub async fn ping(&self) -> Result<(), Error> {
        self.write.ping().await?;
        Ok(self.latest.ping().await?)
    }

    /// The same database, working for the command the current task runs, wherever the value goes: a transaction it opens in
    /// another task counts for that command too.
    pub(crate) fn counting(&self) -> Database {
        Database { commits: self.commits(), ..self.clone() }
    }

    /// The command whose commits a transaction opened now counts for.
    pub(crate) fn commits(&self) -> Option<Commits> {
        self.commits.clone().or_else(Commits::current)
    }

    /// The same database with every [`read`](Self::read) seeing the last commit, never a replica that may lag: for code
    /// written for reads whose answer this time leads to a write.
    pub(crate) fn reading_latest(&self) -> Database {
        Database {
            read: self.latest.clone(),
            replica: false,
            // Bản đọc đông cứng của test đóng vai bản sao trễ: handle này không đọc nó.
            #[cfg(feature = "testing")]
            frozen: Arc::default(),
            ..self.clone()
        }
    }

    /// Whether there is a read replica (`DATABASE_READ_URL`) to ask with [`ping_read_replica`](Self::ping_read_replica).
    #[autoxide_macros::unstable_pub(feature = "host")]
    pub fn has_read_replica(&self) -> bool {
        #[cfg(feature = "testing")]
        {
            self.replica || self.frozen.get().is_some()
        }
        #[cfg(not(feature = "testing"))]
        {
            self.replica
        }
    }

    /// Checks the read replica (`DATABASE_READ_URL`): `None` when there is none, else whether it answers. Kept out of
    /// [`ping`](Self::ping) so a dead replica does not take every instance out of rotation; reported as the metric
    /// `database_read_replica_up` instead.
    #[autoxide_macros::unstable_pub(feature = "host")]
    pub async fn ping_read_replica(&self) -> Option<Result<(), Error>> {
        if !self.has_read_replica() {
            return None;
        }
        Some(self.read().ping().await.map_err(Error::from))
    }

    // Chỉ cho test: từ giờ bản sao đọc là một pool đã đóng (mọi câu đọc trên `read()` lỗi), như bản sao thật ngừng
    // trả lời; ghi, `read_latest()` và `ping()` vẫn ở database chính. Chỉ đặt được một lần (chung chỗ với `frozen`).
    #[cfg(feature = "testing")]
    pub(crate) async fn break_read_replica(&self) -> Result<(), DatabaseError> {
        let dead = sea_orm::Database::connect("sqlite::memory:")
            .await
            .map_err(|error| DatabaseError(format!("dead read replica: {error}")))?;
        dead.clone()
            .close()
            .await
            .map_err(|error| DatabaseError(format!("dead read replica: {error}")))?;
        self.frozen.set(dead).map_err(|_| {
            DatabaseError("the reads of this database are already replaced".to_owned())
        })
    }

    /// The version of the database server, as the database reports it: PostgreSQL's `server_version_num`
    /// (`160004` for 16.4) or SQLite's `sqlite_version()` (`3.54.1`). Used by `autoxide doctor` to compare with
    /// the supported versions.
    #[autoxide_macros::unstable_pub(feature = "host")]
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
    #[autoxide_macros::unstable_pub(feature = "host")]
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
    #[autoxide_macros::unstable_pub(feature = "host")]
    pub async fn close(self) -> Result<(), Error> {
        // Đóng phía đọc trước: trên SQLite, kết nối ĐÓNG CUỐI CÙNG là kết nối gộp
        // file WAL vào file chính, và việc đó cần quyền ghi. `latest` là bản clone của pool đọc khi không có bản sao
        // đọc: đóng lần hai một pool đã đóng không làm gì.
        self.read.close().await?;
        self.latest.close().await?;
        Ok(self.write.close().await?)
    }
}

/// Opens a write transaction on `connection` (see [`Database::begin_write`]).
pub(crate) async fn begin_immediate(
    connection: &DatabaseConnection,
) -> Result<DatabaseTransaction, DbErr> {
    let options = TransactionOptions {
        sqlite_transaction_mode: Some(SqliteTransactionMode::Immediate),
        // `..Default::default()`: các trường còn lại lấy giá trị mặc định.
        ..Default::default()
    };
    connection.begin_with_options(options).await
}

/// Opens a READ-ONLY transaction on `connection` (a read pool) with `isolation` — the one way the kernel opens
/// one (snapshots, time-limited reads). Postgres: `BEGIN` + `SET TRANSACTION … READ ONLY`; SQLite (WAL): a plain
/// read transaction on the read-only pool, which fixes its snapshot from the first read.
pub(crate) async fn begin_read_only(
    connection: &DatabaseConnection,
    isolation: Option<IsolationLevel>,
) -> Result<DatabaseTransaction, DbErr> {
    match connection.get_database_backend() {
        sea_orm::DbBackend::Postgres => {
            connection.begin_with_config(isolation, Some(AccessMode::ReadOnly)).await
        }
        _ => connection.begin().await,
    }
}

/// Lifts the server-side limits of `AUTOXIDE_DATABASE_STATEMENT_TIMEOUT_SECONDS` for the rest of `transaction`
/// (Postgres `SET LOCAL`; SQLite has none): for kernel work meant to run long — migrations, snapshots, copying or
/// exporting a tenant's rows. Pass a transaction: outside one, `SET LOCAL` has no effect (Postgres only warns).
pub(crate) async fn unbounded<C: ConnectionTrait>(transaction: &C) -> Result<(), DbErr> {
    if transaction.get_database_backend() == sea_orm::DbBackend::Postgres {
        transaction.execute_unprepared("SET LOCAL statement_timeout = 0").await?;
        transaction.execute_unprepared("SET LOCAL idle_in_transaction_session_timeout = 0").await?;
    }
    Ok(())
}

/// Whether `error` is a transient conflict where rerunning the transaction may succeed (see
/// [`Database::write_with_retry`]). Walks the cause chain looking for the database's error.
// Hạng thử nghiệm: bên ngoài kernel đi qua `autoxide_kernel::unstable::db::is_transient`.
pub(crate) fn is_transient(error: &(dyn std::error::Error + 'static)) -> bool {
    code_in_chain(error).is_some_and(|code| is_transient_code(&code))
}

/// Whether a database error is in the cause chain of `error`: the database failed, not a rule of the code.
pub(crate) fn is_from_database(error: &(dyn std::error::Error + 'static)) -> bool {
    std::iter::successors(Some(error), |error| error.source()).any(|error| error.is::<DbErr>())
}

/// The [`database_code`] of the first database error in the cause chain of `error`, if any: safe to log, unlike the
/// message of the database (which can quote a value).
pub(crate) fn code_in_chain(error: &(dyn std::error::Error + 'static)) -> Option<String> {
    let mut current = Some(error);
    while let Some(error) = current {
        if let Some(code) = error.downcast_ref::<DbErr>().and_then(database_code) {
            return Some(code);
        }
        current = error.source();
    }
    None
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

/// A new [`Database::instance`] number.
fn next_instance() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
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

#[cfg(test)]
mod tests {
    use super::connect::sqlite_file_has_no_tables;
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

    // Cổng bị từ chối hẳn thì `open` báo ngay (không chờ pool timeout 10 giây) và nói rõ máy, cổng.
    #[tokio::test]
    async fn postgres_cong_bi_tu_choi_bao_loi_nhanh() {
        let url: DatabaseUrl = "postgres://u:p@127.0.0.1:1/db".parse().unwrap();
        let started = std::time::Instant::now();
        let error = connect::open(sea_orm::ConnectOptions::new(url.expose().to_owned()), &url)
            .await
            .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
        assert!(error.to_string().contains("127.0.0.1:1"), "{error}");
        assert!(refused_cause(&url).await.is_some());
        let sqlite: DatabaseUrl = "sqlite://data/x.sqlite".parse().unwrap();
        assert_eq!(refused_cause(&sqlite).await, None);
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
#[autoxide_macros::unstable_pub(feature = "host")]
pub fn statement<I>(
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
