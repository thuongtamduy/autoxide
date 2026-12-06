// Mở kết nối: tuỳ chọn pool đọc / ghi theo database, và lời giải thích khi không mở được (sai cổng, database chưa
// tạo). Tách khỏi `database.rs` theo trách nhiệm; chỉ di chuyển code.

use std::time::Duration;

use sea_orm::sqlx::sqlite::{SqliteJournalMode, SqliteSynchronous};
use sea_orm::{ConnectOptions, DatabaseConnection};

use super::DatabaseError;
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

pub(super) fn write_options(config: &DatabaseConfig) -> ConnectOptions {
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
