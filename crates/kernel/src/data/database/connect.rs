// Mở kết nối: tuỳ chọn pool đọc / ghi theo database, và lời giải thích khi không mở được (sai cổng, database chưa
// tạo). Tách khỏi `database.rs` theo trách nhiệm; chỉ di chuyển code.

use std::time::Duration;

use sea_orm::sqlx::sqlite::{SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sea_orm::{
    ConnectOptions, ConnectionTrait as _, DatabaseConnection, DatabaseConnectionType, DbErr,
    RuntimeErr, SqlxSqliteConnector,
};

use super::{Database, DatabaseError, StatementObserver};
use crate::config::{DatabaseBackend, DatabaseConfig, DatabaseUrl};

pub(super) async fn open(
    options: ConnectOptions,
    url: &DatabaseUrl,
) -> Result<DatabaseConnection, DatabaseError> {
    // Cổng bị từ chối hẳn (máy chạy nhưng không ai nghe) thì thử lại cũng vô ích: báo ngay thay vì chờ hết
    // `acquire_timeout` (mặc định 10 giây). Chỉ "refused" mới dừng sớm; không trả lời / chậm vẫn để driver chờ
    // như cũ, vì database đang khởi động có thể sắp sẵn sàng. SQLite là tệp cục bộ, không có bước này.
    if let Some(cause) = refused_cause(url).await {
        return Err(DatabaseError(format!(
            "cannot connect to `{}`: {cause} (is the database server running and is the port right?)",
            url.redacted()
        )));
    }
    let wait = options.get_acquire_timeout().unwrap_or_default();
    match sea_orm::Database::connect(options).await {
        Ok(connection) => Ok(connection),
        Err(error) => {
            // Thông báo dùng URL đã che mật khẩu; lỗi của driver không chứa mật khẩu.
            let text = error.to_string();
            if let Some(message) = locked_file(url, &text, wait).await {
                return Err(DatabaseError(message));
            }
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

// File SQLite có sẵn mà mở quá hạn: driver chỉ báo "pool timed out", đọc như sai địa chỉ. Thường là tiến trình khác giữ khoá
// ghi, nhưng ổ đĩa treo hay máy quá bận cũng ra đúng lỗi đó: hỏi SQLite, chỉ nói khoá khi biết là khoá, không thì nêu các khả
// năng. Lời báo không nêu địa chỉ (chỉ tên file): báo cáo của `upgrade` được giữ nguyên văn câu này.
pub(super) async fn locked_file(url: &DatabaseUrl, error: &str, wait: Duration) -> Option<String> {
    let path = url.sqlite_path().filter(|path| path.is_file())?;
    let mut locked =
        ["database is locked", "database table is locked"].iter().any(|text| error.contains(text));
    if !locked {
        if !error.contains("pool timed out") {
            return None;
        }
        locked = write_lock_is_held(&path).await;
    }
    let file = path.file_name().unwrap_or(path.as_os_str()).display();
    let seconds = wait.as_secs();
    let setting = crate::config::database::WAIT_SECONDS.name;
    Some(if locked {
        format!(
            "the database file `{file}` is there, but another process is holding its write lock (a long write, a \
             migration, a backup or an open SQLite shell). Nothing was changed: wait for that process or stop it, then \
             run again; `{setting}` ({seconds} now) sets how many seconds to wait for the lock"
        )
    } else {
        format!(
            "the database file `{file}` is there, but it could not be opened within {seconds} seconds. Either another \
             process kept it locked until just now (a long write, a migration, a backup or an open SQLite shell), or the \
             disk it is on is slow or not answering, or this machine is overloaded. Check these, then run again; \
             `{setting}` sets how many seconds to wait"
        )
    })
}

/// How long [`write_lock_is_held`] waits for an answer: a disk that does not answer must not hold the error back.
const LOCK_PROBE: Duration = Duration::from_secs(3);

/// Whether SQLite itself says that someone holds the write lock of the file at `path` right now: asks for the lock once,
/// without waiting, and gives it back. Any doubt (no answer, another error) is `false`.
async fn write_lock_is_held(path: &std::path::Path) -> bool {
    use sea_orm::sqlx::{ConnectOptions as _, Connection as _, Error, Executor as _};
    let options = sea_orm::sqlx::sqlite::SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(false)
        .busy_timeout(Duration::ZERO)
        .disable_statement_logging();
    let probe = async {
        let mut connection = options.connect().await?;
        connection.execute("BEGIN IMMEDIATE").await?;
        connection.execute("ROLLBACK").await?;
        connection.close().await
    };
    let answer: Result<Result<(), Error>, _> = tokio::time::timeout(LOCK_PROBE, probe).await;
    let Ok(Err(error)) = answer else { return false };
    let code = error.as_database_error().and_then(|database| database.code());
    code.is_some_and(|code| super::is_transient_code(&code))
}

// Postgres ghi vào lỗi dòng mã nguồn của chính nó ("... does not exist at line 1021"): vô nghĩa với người dùng.
pub(super) fn without_server_line(text: &str) -> &str {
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
pub(super) fn missing_database_hint(url: &DatabaseUrl, error: &str) -> Option<String> {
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
pub(super) async fn tcp_cause(url: &DatabaseUrl) -> Option<String> {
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

// `Some` chỉ khi máy chủ từ chối kết nối TCP rõ ràng (`ConnectionRefused`); mọi trường hợp khác (nghe được, chậm,
// lỗi DNS, URL không có đích TCP, SQLite) là `None` để luồng kết nối thường chạy.
pub(super) async fn refused_cause(url: &DatabaseUrl) -> Option<String> {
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
        Ok(Err(error)) if error.kind() == std::io::ErrorKind::ConnectionRefused => {
            Some(format!("cannot reach {host}:{port}: {error}"))
        }
        _ => None,
    }
}

// Máy và cổng để thăm dò TCP, hoặc `None` khi URL không nói rõ một đích TCP: host là unix socket (`/var/run/...`,
// hay `%2F...` mã hoá), hay query `host`/`hostaddr`/`port` đổi đích thật của driver. Thăm dò sai đích thì "nguyên nhân
// gốc" bịa ra còn tệ hơn không có.
pub(super) fn probe_target(url: &str) -> Option<(String, u16)> {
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

impl Database {
    /// SQLite only: a separate connection to the same file with foreign keys off, for a migration that rebuilds a table.
    /// The caller closes it. The write connection of this value keeps foreign keys on.
    //
    // `PRAGMA foreign_keys` không có tác dụng trong transaction, và bật / tắt trên kết nối ghi chung thì câu ghi khác
    // xen vào giữa hai lần sẽ chạy không có foreign key.
    pub(crate) async fn without_foreign_keys(&self) -> Result<DatabaseConnection, DbErr> {
        let DatabaseConnectionType::SqlxSqlitePoolConnection(_) = &self.write.inner else {
            return Err(DbErr::Custom("only SQLite can turn foreign keys off".to_owned()));
        };
        let pool = self.write.get_sqlite_connection_pool();
        let options = pool.connect_options().as_ref().clone().foreign_keys(false);
        // Thống kê do kết nối ghi lo (`gather_statistics`); đóng kết nối này không phải chạy lại.
        let options = options.optimize_on_close(false, None);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .acquire_timeout(pool.options().get_acquire_timeout())
            .connect_with(options)
            .await
            .map_err(|error| DbErr::Conn(RuntimeErr::SqlxError(error.into())))?;
        let mut connection = SqlxSqliteConnector::from_sqlx_sqlite_pool(pool);
        if let Some(StatementObserver(observer)) = self.observer.clone() {
            connection.set_metric_callback(move |info| observer(&info.statement.sql));
        }
        Ok(connection)
    }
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
        // Log câu lệnh SQL do cấu hình log quyết định (`AUTOXIDE_LOG_*`);
        // mặc định của thư viện là in mọi câu lệnh ở mức INFO.
        .sqlx_logging(false);
    options
}

/// Number of rows each SQLite index reads when gathering statistics (`PRAGMA analysis_limit`): the level SQLite
/// recommends, enough for the planner, a few hundred milliseconds even for tables with millions of rows.
const ANALYSIS_LIMIT: u32 = 400;

pub(super) fn write_options(config: &DatabaseConfig) -> ConnectOptions {
    let mut options = base_options(config, &config.url);
    let wait = config.wait;
    match config.url.backend() {
        DatabaseBackend::Sqlite => {
            if let Some(path) = config.url.sqlite_path() {
                owner_only_sqlite_files(&path);
            }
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
                        // Thống kê cho bộ lập kế hoạch truy vấn: lúc mở do `gather_statistics` lo; đóng kết nối
                        // thì chạy lại (theo thay đổi từ lúc mở; gặp khoá thì pool bỏ qua lỗi).
                        .analysis_limit(ANALYSIS_LIMIT)
                        .optimize_on_close(true, ANALYSIS_LIMIT)
                });
        }
        DatabaseBackend::Postgres => {
            let limits = server_limits(config);
            options.max_connections(config.write_connections).map_sqlx_postgres_opts(
                move |postgres| postgres.application_name("autoxide").options(limits.clone()),
            );
        }
    }
    options
}

// Thống kê cho bộ lập kế hoạch truy vấn, một lần lúc mở database: không có `sqlite_stat1` thì SQLite có thể chọn sai
// index — trên 1 triệu bình luận, luồng bình luận quét theo `(tenant_id, id)` mất 0,4 s thay vì 0,4 ms. Postgres tự
// `ANALYZE` (autovacuum); SQLite thì không. Cờ 0x10002: xét MỌI bảng, chỉ phân tích bảng cần, mỗi index đọc tối đa
// `analysis_limit` dòng nên nhanh cả khi bảng lớn.
//
// Không đặt trong pragma của kết nối: `optimize` cần khoá ghi, nên khi bên khác đang ghi thì cả việc mở database hỏng theo.
// Đây chỉ là việc phụ: không chờ khoá (`busy_timeout` bằng 0 trong lúc chạy; không thì mỗi lần mở đứng chờ hết `wait`), gặp
// khoá thì bỏ qua — lần đóng, lần mở sau và lượt dọn mỗi giờ của worker làm lại. Lỗi khác vẫn báo. Pool ghi có đúng một kết
// nối và chưa ai khác dùng nó, nên ba câu chạy trên cùng kết nối.
pub(super) async fn gather_statistics(
    write: &DatabaseConnection,
    config: &DatabaseConfig,
) -> Result<(), DatabaseError> {
    if config.url.backend() != DatabaseBackend::Sqlite {
        return Ok(());
    }
    let failed = |error: DbErr| {
        DatabaseError(format!("cannot connect to `{}`: {error}", config.url.redacted()))
    };
    write.execute_unprepared("PRAGMA busy_timeout = 0").await.map_err(failed)?;
    let gathered = write.execute_unprepared("PRAGMA optimize = 0x10002").await;
    let wait = format!("PRAGMA busy_timeout = {}", config.wait.as_millis());
    write.execute_unprepared(&wait).await.map_err(failed)?;
    match gathered {
        Err(error)
            if super::database_code(&error).is_some_and(|code| super::is_transient_code(&code)) =>
        {
            tracing::debug!(%error, "query planner statistics left for later: another connection is writing");
            Ok(())
        }
        other => other.map(|_| ()).map_err(failed),
    }
}

// Trần phía server của Postgres cho mọi kết nối của hai pool (không cho kết nối riêng của khoá migration — transaction
// của nó mở suốt migration): huỷ future của sqlx (request hết giờ) không dừng câu trên server — kết nối trả về pool chờ
// câu chạy xong (`ping` chờ `ReadyForQuery`), câu vẫn giữ lock tới khi xong. `statement_timeout` chặn câu chạy quá
// lâu; `idle_in_transaction_session_timeout` chặn transaction bỏ dở giữ lock. Việc dài của kernel bỏ trần trong
// transaction của nó (`database::unbounded`). Mili giây: đơn vị mặc định của hai biến.
fn server_limits(config: &DatabaseConfig) -> Vec<(&'static str, u128)> {
    match config.statement_timeout {
        Some(limit) => vec![
            ("statement_timeout", limit.as_millis()),
            ("idle_in_transaction_session_timeout", limit.as_millis()),
        ],
        None => Vec::new(),
    }
}

// Thư mục chứa file SQLite (thư mục cha của đường dẫn đã giải mã `%xx`, đúng chỗ sqlx sẽ mở file). Thư mục MỚI chỉ
// người chạy tiến trình vào được (`0700`) ngay lúc tạo — không có khoảnh khắc nào người khác trên máy đọc được tên
// file hay file `-wal` mới tạo; thư mục có sẵn giữ nguyên quyền (người cài có thể cố ý chia cho nhóm). Windows: như
// `create_dir_all` (quyền theo ACL của thư mục cha). Gọi hệ thống file đồng bộ trong hàm async: chỉ chạy một lần lúc
// khởi động, trước khi phục vụ request nào.
pub(super) fn create_sqlite_directory(url: &DatabaseUrl) -> Result<(), DatabaseError> {
    let Some(path) = url.sqlite_path() else {
        return Ok(());
    };
    let Some(directory) = path.parent() else { return Ok(()) };
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(directory).map_err(|error| {
        DatabaseError(format!(
            "cannot create directory `{}` for the SQLite file: {error}",
            directory.display()
        ))
    })
}

// File SQLite (cùng `-wal`, `-shm`) chứa mọi dữ liệu, cả mã băm mật khẩu và secret: chỉ người chạy tiến trình được
// đọc / ghi (`0600`). SQLite tự tạo file theo umask (thường thành `0644`, ai trên máy cũng đọc được), nên tạo trước file
// rỗng với `0600`; `-wal` và `-shm` SQLite tạo cùng quyền với file chính. File có sẵn (bản cài cũ) thì bỏ quyền của nhóm
// và người khác. Chỉ Unix (Windows dùng ACL của thư mục). Gọi hệ thống file đồng bộ: chỉ chạy một lần lúc mở pool ghi.
// Không làm được thì ghi log rồi để SQLite mở như cũ — lỗi thật (không có quyền ghi thư mục) SQLite sẽ báo.
fn owner_only_sqlite_files(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
        if !path.exists() {
            let created =
                std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path);
            // `AlreadyExists`: tiến trình khác vừa tạo — xử lý như file có sẵn bên dưới.
            if let Err(error) = created
                && error.kind() != std::io::ErrorKind::AlreadyExists
            {
                tracing::warn!(path = %path.display(), error = %error, "cannot create the SQLite file");
                return;
            }
        }
        let mut wal = path.as_os_str().to_owned();
        wal.push("-wal");
        let mut shm = path.as_os_str().to_owned();
        shm.push("-shm");
        for file in [path.to_path_buf(), wal.into(), shm.into()] {
            let Ok(metadata) = std::fs::metadata(&file) else { continue };
            let mode = metadata.permissions().mode();
            if mode & 0o077 == 0 {
                continue;
            }
            match std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode & 0o700)) {
                Ok(()) => tracing::info!(
                    path = %file.display(),
                    "the SQLite file was readable by other users; it is now readable only by its owner"
                ),
                Err(error) => tracing::warn!(
                    path = %file.display(),
                    error = %error,
                    "the SQLite file is readable by other users and its permissions cannot be changed"
                ),
            }
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

// Pool chỉ đọc trên `url`: pool đọc (`autoxide-read`, có thể là bản sao đọc), hay pool đọc bản mới nhất trên
// database chính khi có bản sao (`autoxide-latest`). `application_name` giúp nhận ra pool trong `pg_stat_activity`.
pub(super) fn read_options(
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
            let limits = server_limits(config);
            options.map_sqlx_postgres_opts(move |postgres| {
                postgres
                    .application_name(application_name)
                    // Mọi transaction trên kết nối này mặc định chỉ đọc.
                    .options([("default_transaction_read_only", "on")])
                    .options(limits.clone())
            });
        }
    }
    options
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::super::Database;
    use crate::config::DatabaseConfig;

    fn mode(path: &std::path::Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    // Quyền file chỉ có nghĩa với SQLite (Postgres giữ dữ liệu trong máy chủ database của nó).
    #[tokio::test]
    async fn file_sqlite_chi_chu_so_huu_doc_duoc() {
        let dir = std::env::temp_dir().join(format!("autoxide-filemode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Dọn thư mục tạm cả khi test hỏng giữa chừng (`Drop` chạy khi panic).
        let _cleanup = RemoveOnDrop(dir.clone());
        let open = async |file: &std::path::Path| {
            let url = format!("sqlite://{}", file.display());
            let source = crate::config::ConfigSource::from_pairs([("DATABASE_URL", url.as_str())]);
            let mut reader = crate::config::ConfigReader::new(&source);
            let config = DatabaseConfig::read(&mut reader);
            let (config, _) = reader.finish(config).unwrap();
            Database::connect(&config).await.unwrap()
        };

        // File mới: chính file, `-wal`, `-shm` đều `0600`.
        let fresh = dir.join("fresh.sqlite");
        let database = open(&fresh).await;
        sea_orm::ConnectionTrait::execute_unprepared(
            database.write(),
            "CREATE TABLE t (id INTEGER)",
        )
        .await
        .unwrap();
        for suffix in ["", "-wal", "-shm"] {
            let path = std::path::PathBuf::from(format!("{}{suffix}", fresh.display()));
            assert_eq!(mode(&path), 0o600, "{}", path.display());
        }
        database.close().await.unwrap();

        // File có sẵn ai cũng đọc được (bản cài cũ): mở lại thì chỉ còn chủ sở hữu.
        let old = dir.join("old.sqlite");
        std::fs::write(&old, b"").unwrap();
        std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o644)).unwrap();
        let database = open(&old).await;
        assert_eq!(mode(&old), 0o600);
        database.close().await.unwrap();

        // Đường dẫn có `%xx` (sqlx giải mã): siết đúng file sqlx mở.
        let spaced = dir.join("with space.sqlite");
        std::fs::write(&spaced, b"").unwrap();
        std::fs::set_permissions(&spaced, std::fs::Permissions::from_mode(0o644)).unwrap();
        let encoded = dir.join("with%20space.sqlite");
        let database = open(&encoded).await;
        assert_eq!(mode(&spaced), 0o600);
        assert!(!encoded.exists(), "no file at the undecoded path");
        database.close().await.unwrap();
    }

    // Thư mục dữ liệu mới tạo: `0700` từng cấp ngay lúc tạo; thư mục có sẵn giữ quyền; `%xx` giải mã trước khi tạo.
    #[tokio::test]
    async fn thu_muc_du_lieu_moi_chi_chu_so_huu_vao_duoc() {
        let dir = std::env::temp_dir().join(format!("autoxide-dirmode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _cleanup = RemoveOnDrop(dir.clone());
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let open = async |file: &std::path::Path| {
            let url = format!("sqlite://{}", file.display());
            let source = crate::config::ConfigSource::from_pairs([("DATABASE_URL", url.as_str())]);
            let mut reader = crate::config::ConfigReader::new(&source);
            let config = DatabaseConfig::read(&mut reader);
            let (config, _) = reader.finish(config).unwrap();
            Database::connect(&config).await.unwrap()
        };

        let database = open(&dir.join("data/main/app.sqlite")).await;
        database.close().await.unwrap();
        assert_eq!(mode(&dir.join("data")), 0o700);
        assert_eq!(mode(&dir.join("data/main")), 0o700);
        assert_eq!(mode(&dir), 0o755);
        assert!(dir.join("data/main/app.sqlite").exists());

        // `%20` là dấu cách: thư mục tạo ở đường dẫn đã giải mã, không ở chỗ có `%20`.
        let database = open(&dir.join("with%20space/app.sqlite")).await;
        database.close().await.unwrap();
        assert_eq!(mode(&dir.join("with space")), 0o700);
        assert!(dir.join("with space/app.sqlite").exists());
        assert!(!dir.join("with%20space").exists(), "no directory at the undecoded path");
    }

    // Chỉ khoá mới được bỏ qua lúc lập thống kê: lỗi khác (ở đây một trang index hỏng) vẫn làm việc mở database báo lỗi.
    // Hỏng trang của file là chuyện riêng của SQLite.
    #[tokio::test]
    async fn lap_thong_ke_gap_file_hong_thi_van_bao_loi() {
        use sea_orm::sqlx::{ConnectOptions as _, Connection as _, Executor as _};
        use std::io::{Seek as _, Write as _};

        let dir = std::env::temp_dir().join(format!("autoxide-broken-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        let _cleanup = RemoveOnDrop(dir.clone());
        let file = dir.join("app.sqlite");
        let options = sea_orm::sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&file)
            .page_size(4096)
            .create_if_missing(true);
        let mut connection = options.connect().await.unwrap();
        for sql in [
            "CREATE TABLE t (id INTEGER, name TEXT)",
            "CREATE INDEX t_name ON t (name)",
            "INSERT INTO t VALUES (1, 'a'), (2, 'b')",
        ] {
            connection.execute(sql).await.unwrap();
        }
        let page: i64 =
            sea_orm::sqlx::query_scalar("SELECT rootpage FROM sqlite_master WHERE name = 't_name'")
                .fetch_one(&mut connection)
                .await
                .unwrap();
        connection.close().await.unwrap();
        let mut raw = std::fs::OpenOptions::new().write(true).open(&file).unwrap();
        let start = (u64::try_from(page).unwrap() - 1) * 4096;
        raw.seek(std::io::SeekFrom::Start(start)).unwrap();
        raw.write_all(&[0xff; 4096]).unwrap();
        drop(raw);

        let url = format!("sqlite://{}", file.display());
        let source = crate::config::ConfigSource::from_pairs([("DATABASE_URL", url.as_str())]);
        let mut reader = crate::config::ConfigReader::new(&source);
        let config = DatabaseConfig::read(&mut reader);
        let (config, _) = reader.finish(config).unwrap();
        let error = Database::connect(&config).await.unwrap_err().to_string();
        assert!(error.contains("malformed"), "{error}");
    }

    // Hết hạn chờ mà file không ai khoá (ổ đĩa treo, máy quá bận): không được khẳng định có tiến trình khác giữ khoá. Có bên
    // giữ thật thì nói đúng là khoá, kể cả khi driver chỉ báo "pool timed out".
    #[tokio::test]
    async fn het_han_cho_chi_noi_khoa_khi_co_ben_giu_khoa() {
        use sea_orm::sqlx::{ConnectOptions as _, Connection as _, Executor as _};
        let dir = std::env::temp_dir().join(format!("autoxide-lockword-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _cleanup = RemoveOnDrop(dir.clone());
        let file = dir.join("app.sqlite");
        let url: crate::config::DatabaseUrl =
            format!("sqlite://{}", file.display()).parse().unwrap();
        let wait = std::time::Duration::from_secs(7);
        let explain = async |error: &str| super::locked_file(&url, error, wait).await;
        let timed_out = "Connection Error: pool timed out while waiting for an open connection";
        assert_eq!(explain(timed_out).await, None, "no file: another message");

        let options = sea_orm::sqlx::sqlite::SqliteConnectOptions::new().filename(&file);
        let mut other = options.create_if_missing(true).connect().await.unwrap();
        other.execute("CREATE TABLE t (id INTEGER)").await.unwrap();
        let unknown = explain(timed_out).await.unwrap();
        assert!(!unknown.contains("is holding"), "{unknown}");
        for part in ["`app.sqlite`", "7 seconds", "another process", "disk", "WAIT_SECONDS"] {
            assert!(unknown.contains(part), "{part}: {unknown}");
        }
        assert!(!unknown.contains(&dir.display().to_string()), "only the name: {unknown}");

        other.execute("BEGIN IMMEDIATE").await.unwrap();
        for error in [timed_out, "error returned from database: (code: 5) database is locked"] {
            let locked = explain(error).await.unwrap();
            assert!(locked.contains("another process is holding its write lock"), "{locked}");
        }
        assert_eq!(explain("file is not a database").await, None);
        other.close().await.unwrap();
    }

    struct RemoveOnDrop(std::path::PathBuf);

    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
