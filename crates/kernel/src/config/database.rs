//! Database configuration.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use super::{ConfigReader, Invalid, Setting, parse_in_range};

pub const DATABASE_URL: Setting = Setting::new(
    "DATABASE_URL",
    "Database to use. SQLite: `sqlite://path/to/file.sqlite` (the file and its directory are \
     created when missing). PostgreSQL (19 recommended; 16 and 18 supported): \
     `postgres://user:password@host:5432/database`.",
)
.stable()
.with_default("sqlite://data/autoxide.sqlite")
// URL của Postgres chứa mật khẩu.
.secret();

pub const DATABASE_READ_URL: Setting = Setting::new(
    "DATABASE_READ_URL",
    "PostgreSQL only: a read replica to send read queries to. When unset, reads use DATABASE_URL. \
     When set, reads that must see the latest commit use a separate read-only pool on DATABASE_URL \
     (at most the smaller of AUTOXIDE_DATABASE_READ_CONNECTIONS and \
     AUTOXIDE_DATABASE_WRITE_CONNECTIONS connections).",
)
.stable()
.with_example("postgres://user:password@replica:5432/database")
.secret();

pub const WRITE_CONNECTIONS: Setting = Setting::new(
    "AUTOXIDE_DATABASE_WRITE_CONNECTIONS",
    "Maximum number of connections used for writes. SQLite always uses exactly one, \
     because SQLite allows a single writer at a time.",
)
.stable()
.with_default("10");

pub const READ_CONNECTIONS: Setting = Setting::new(
    "AUTOXIDE_DATABASE_READ_CONNECTIONS",
    "Maximum number of connections used for read queries.",
)
.stable()
.with_default("10");

pub const WAIT_SECONDS: Setting = Setting::new(
    "AUTOXIDE_DATABASE_WAIT_SECONDS",
    "How long a query waits for a free connection, or for a lock held by another writer, \
     before failing.",
)
.with_default("10");

pub const STATEMENT_TIMEOUT_SECONDS: Setting = Setting::new(
    "AUTOXIDE_DATABASE_STATEMENT_TIMEOUT_SECONDS",
    "PostgreSQL only: the server stops a statement that runs longer than this, and ends a session left idle \
     inside a transaction this long (`statement_timeout`, `idle_in_transaction_session_timeout`), so a request \
     cancelled by its timeout does not leave its statement running and holding locks. Kernel work meant to run \
     long (migrations, snapshots, backups, tenant copies and exports) lifts it for its own transaction. `0` turns \
     it off. SQLite ignores it.",
)
.with_default("60");

/// The two databases Autoxide supports. Where code must branch on the database, it uses `match` on this
/// type: adding a new database makes the compiler point out every place that needs handling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseBackend {
    Sqlite,
    Postgres,
}

/// A database connection URL, checked to belong to a supported database.
///
/// `Debug` masks the password, so this type (and every struct containing it) is safe to print in logs. To
/// get the real URL for connecting, call [`expose`](Self::expose).
#[derive(Clone, PartialEq, Eq)]
pub struct DatabaseUrl {
    url: String,
    backend: DatabaseBackend,
}

impl DatabaseUrl {
    pub fn backend(&self) -> DatabaseBackend {
        self.backend
    }

    /// The full URL, WITH the password. Use only to open connections; never print or log it. Only the binary and
    /// the test kit open connections (feature `host`).
    #[autoxide_macros::unstable_pub(feature = "host")]
    pub fn expose(&self) -> &str {
        &self.url
    }

    /// The URL with the password replaced by `***`, for printing.
    pub fn redacted(&self) -> String {
        redact_password(&self.url)
    }

    /// The file a SQLite URL opens, with `%XX` sequences decoded as the driver decodes them; `None` for Postgres, for
    /// in-memory SQLite, and for a path that is not UTF-8 once decoded (the driver refuses to open it).
    pub fn sqlite_path(&self) -> Option<PathBuf> {
        if self.backend != DatabaseBackend::Sqlite || self.is_sqlite_in_memory() {
            return None;
        }
        // Mọi chỗ (khoá migration, quyền file, dọn file) dùng đường dẫn này: chưa giải mã thì hai cách viết cùng một file
        // cho hai khoá khác nhau, và thư mục thừa tên có `%20`.
        String::from_utf8(percent_decoded_bytes(sqlite_location(&self.url).0))
            .ok()
            .map(PathBuf::from)
    }

    /// Whether the URL points to an in-memory SQLite database (`sqlite::memory:`, `?mode=memory`)?
    fn is_sqlite_in_memory(&self) -> bool {
        let (path, query) = sqlite_location(&self.url);
        self.backend == DatabaseBackend::Sqlite
            && (path.is_empty()
                // So sau khi giải mã: driver so chữ thô, nhưng SQLite vẫn mở tên file `:memory:` trong bộ nhớ.
                || percent_decoded(path) == ":memory:"
                // Driver giải mã cả tên lẫn giá trị của tham số.
                || query
                    .split('&')
                    .any(|pair| matches!(percent_decoded(pair).as_str(), "mode=memory" | "vfs=memdb")))
    }
}

impl FromStr for DatabaseUrl {
    // Lỗi là một câu cho người cài đặt đọc; `ConfigReader` ghép tên biến vào.
    type Err = String;

    fn from_str(url: &str) -> Result<Self, Self::Err> {
        let backend = if url.starts_with("sqlite:") {
            // SQLite tự hiểu tên file `file:…` là một URI thứ hai, có tham số riêng (kể cả chạy trong bộ nhớ): file thật mở
            // ra không còn là `sqlite_path()`.
            if percent_decoded(sqlite_location(url).0).starts_with("file:") {
                return Err("must hold a file path after `sqlite:`, not a SQLite `file:` URI — for example \
                            `sqlite://data/autoxide.sqlite`"
                    .to_owned());
            }
            DatabaseBackend::Sqlite
        } else if url.starts_with("postgres://") || url.starts_with("postgresql://") {
            DatabaseBackend::Postgres
        } else {
            return Err("must start with `sqlite:` or `postgres://` — SQLite and PostgreSQL \
                        are the supported databases"
                .to_owned());
        };
        Ok(DatabaseUrl { url: url.to_owned(), backend })
    }
}

impl fmt::Debug for DatabaseUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DatabaseUrl({})", self.redacted())
    }
}

/// Splits a SQLite URL into (file path, query string). Accepts all three forms: `sqlite:file`,
/// `sqlite://file` and `sqlite:///abs/file`.
fn sqlite_location(url: &str) -> (&str, &str) {
    let rest = url.strip_prefix("sqlite:").unwrap_or(url);
    let rest = rest.strip_prefix("//").unwrap_or(rest);
    rest.split_once('?').unwrap_or((rest, ""))
}

/// Replaces the password in a URL of the form `scheme://user:password@host/...` with `***`, and the value of a
/// `password=` query parameter (`postgres://user@host/db?password=…`, which Postgres drivers accept). A URL without a
/// password is kept as is.
pub fn redact_password(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    // Che tham số mật khẩu của query TRƯỚC, trên cả chuỗi: phần sau dấu `@` cuối có thể là query (`?user=a@b&password=…`)
    // nên tách userinfo trước thì không còn thấy `?` để che.
    let rest = redact_query_password(rest);
    // Mật khẩu chưa mã hoá có thể chứa `@`, `/`, `?`, `#`: lấy dấu `@` CUỐI (tên máy không có `@`). Nếu đường dẫn / query
    // cũng có `@` thì che thừa (mất cả cổng, đường dẫn trong log) — an toàn hơn che thiếu.
    let rest = match rest.rfind('@') {
        Some(at) => match rest[..at].split_once(':') {
            Some((user, _password)) => format!("{user}:***{}", &rest[at..]),
            None => rest,
        },
        None => rest,
    };
    format!("{scheme}://{rest}")
}

/// `text` with the value of every `name=value` pair after a `?` or `&` whose name, percent-decoded, ends in
/// `password` (any case) replaced by `***`, up to the next `&` or `#`.
fn redact_query_password(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(['?', '&']) {
        out.push_str(&rest[..=start]);
        rest = &rest[start + 1..];
        let end = rest.find(['&', '#']).unwrap_or(rest.len());
        let pair = &rest[..end];
        match pair.split_once('=') {
            Some((name, _)) if percent_decoded(name).to_ascii_lowercase().ends_with("password") => {
                out.push_str(name);
                out.push_str("=***");
                rest = &rest[end..];
            }
            _ => {}
        }
    }
    out.push_str(rest);
    out
}

/// `text` with `%XX` sequences decoded (bytes that are not valid UTF-8 become `?`).
fn percent_decoded(text: &str) -> String {
    String::from_utf8_lossy(&percent_decoded_bytes(text)).replace('\u{fffd}', "?")
}

/// `text` with `%XX` sequences decoded; a `%` not followed by two hexadecimal digits stays as it is.
fn percent_decoded_bytes(text: &str) -> Vec<u8> {
    let digit = |byte: u8| char::from(byte).to_digit(16).and_then(|digit| u8::try_from(digit).ok());
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = bytes.get(index + 1..index + 3);
        match (bytes[index], hex.and_then(|pair| Some(digit(pair[0])? * 16 + digit(pair[1])?))) {
            (b'%', Some(byte)) => {
                decoded.push(byte);
                index += 3;
            }
            (byte, _) => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    decoded
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DatabaseConfig {
    /// The primary database: every write goes here.
    pub url: DatabaseUrl,
    /// The Postgres read replica for reads; with `None`, reads come from `url`.
    pub read_url: Option<DatabaseUrl>,
    /// The maximum number of write connections (Postgres). SQLite always uses one.
    pub write_connections: u32,
    /// The maximum number of read connections.
    pub read_connections: u32,
    /// How long to wait for an idle connection, or for the lock held by another writer.
    pub wait: Duration,
    /// Postgres: the server-side limit of one statement, and of a session idle inside a transaction; `None`: none.
    pub statement_timeout: Option<Duration>,
}

impl DatabaseConfig {
    /// Reads the database variables (`DATABASE_URL`, `DATABASE_READ_URL`, the pool sizes). Only the binary and the
    /// test kit read them (feature `host`): a module never opens a database itself.
    #[autoxide_macros::unstable_pub(feature = "host")]
    pub fn read(reader: &mut ConfigReader) -> Result<Self, Invalid> {
        // Đọc hết trước, dùng `?` sau: một biến sai không chặn việc kiểm biến khác.
        let url = reader.get::<DatabaseUrl>(&DATABASE_URL);
        let read_url = reader.optional::<DatabaseUrl>(&DATABASE_READ_URL);
        let write_connections =
            reader.get_with(&WRITE_CONNECTIONS, |raw| parse_in_range(raw, 1u32, 1000));
        let read_connections =
            reader.get_with(&READ_CONNECTIONS, |raw| parse_in_range(raw, 1u32, 1000));
        let wait = reader.get_with(&WAIT_SECONDS, |raw| parse_in_range(raw, 1u64, 300));
        let statement_timeout =
            reader.get_with(&STATEMENT_TIMEOUT_SECONDS, |raw| parse_in_range(raw, 0u64, 86_400));
        let (url, read_url) = (url?, read_url?);

        if url.is_sqlite_in_memory() {
            return reader.reject(
                &DATABASE_URL,
                "in-memory SQLite is not supported: every connection would see its own empty \
                 database. Use a file, for example `sqlite://data/autoxide.sqlite`",
            );
        }
        if let Some(read_url) = &read_url {
            let both_postgres = url.backend() == DatabaseBackend::Postgres
                && read_url.backend() == DatabaseBackend::Postgres;
            if !both_postgres {
                return reader.reject(
                    &DATABASE_READ_URL,
                    "is only for a PostgreSQL read replica: both DATABASE_URL and \
                     DATABASE_READ_URL must be `postgres://` URLs. Unset it when using SQLite",
                );
            }
        }

        Ok(DatabaseConfig {
            url,
            read_url,
            write_connections: write_connections?,
            read_connections: read_connections?,
            wait: Duration::from_secs(wait?),
            statement_timeout: Some(statement_timeout?)
                .filter(|seconds| *seconds > 0)
                .map(Duration::from_secs),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ConfigSource;

    fn read(pairs: &[(&str, &str)]) -> Result<DatabaseConfig, String> {
        let source = ConfigSource::from_pairs(pairs.iter().copied());
        let mut reader = ConfigReader::new(&source);
        let config = DatabaseConfig::read(&mut reader);
        reader.finish(config).map(|(config, _)| config).map_err(|errors| errors.to_string())
    }

    #[test]
    fn mac_dinh_la_sqlite_trong_thu_muc_data() {
        let config = read(&[]).unwrap();
        assert_eq!(config.url.backend(), DatabaseBackend::Sqlite);
        assert_eq!(config.url.expose(), "sqlite://data/autoxide.sqlite");
        assert_eq!(config.read_url, None);
        assert_eq!((config.write_connections, config.read_connections), (10, 10));
        assert_eq!(config.wait, Duration::from_secs(10));
        assert_eq!(config.statement_timeout, Some(Duration::from_secs(60)));
        let off = read(&[("AUTOXIDE_DATABASE_STATEMENT_TIMEOUT_SECONDS", "0")]).unwrap();
        assert_eq!(off.statement_timeout, None);
    }

    #[test]
    fn duong_dan_file_sqlite_doc_duoc_tu_moi_dang_url() {
        for (url, path) in [
            ("sqlite://data/autoxide.sqlite", "data/autoxide.sqlite"),
            ("sqlite://data/autoxide.sqlite?mode=rwc", "data/autoxide.sqlite"),
            ("sqlite:data/autoxide.sqlite", "data/autoxide.sqlite"),
            ("sqlite:///var/lib/autoxide/db.sqlite", "/var/lib/autoxide/db.sqlite"),
            // `%xx` giải mã như driver; `%` lẻ hay không phải hex giữ nguyên (`%+1` cũng vậy), `?` mã hoá thuộc tên file.
            ("sqlite:///data/my%20app/app.sqlite", "/data/my app/app.sqlite"),
            ("sqlite:///data/my app/app.sqlite", "/data/my app/app.sqlite"),
            ("sqlite://data/a%3Fb%23c.sqlite?mode=rwc", "data/a?b#c.sqlite"),
            ("sqlite://data/%C4%91.sqlite", "data/đ.sqlite"),
            ("sqlite://data/100%.sqlite", "data/100%.sqlite"),
            ("sqlite://data/%+1%zz.sqlite", "data/%+1%zz.sqlite"),
        ] {
            let config = read(&[("DATABASE_URL", url)]).unwrap();
            assert_eq!(config.url.sqlite_path(), Some(PathBuf::from(path)), "{url}");
        }
        let postgres = read(&[("DATABASE_URL", "postgres://h/db")]).unwrap();
        assert_eq!(postgres.url.sqlite_path(), None);
        // Giải mã ra không phải UTF-8: driver từ chối URL này, không có file nào.
        let broken = read(&[("DATABASE_URL", "sqlite://data/%FF.sqlite")]).unwrap();
        assert_eq!(broken.url.sqlite_path(), None);
    }

    #[test]
    fn sqlite_viet_bang_uri_file_bi_tu_choi() {
        for url in
            ["sqlite:file::memory:?mode=rwc", "sqlite://file%3A%3Amemory%3A", "sqlite:file:a.db"]
        {
            let message = read(&[("DATABASE_URL", url)]).unwrap_err();
            assert!(message.contains("not a SQLite `file:` URI"), "{url}: {message}");
        }
    }

    #[test]
    fn sqlite_trong_bo_nho_bi_tu_choi() {
        for url in [
            "sqlite::memory:",
            "sqlite://:memory:",
            "sqlite:",
            "sqlite://x?mode=memory",
            "sqlite://%3Amemory%3A",
            "sqlite://x?mode=%6Demory",
            "sqlite://x?mode=rwc&%6Dode=mem%6Fry",
            "sqlite://x?vfs=memdb",
        ] {
            let message = read(&[("DATABASE_URL", url)]).unwrap_err();
            assert!(
                message.contains("DATABASE_URL: in-memory SQLite is not supported"),
                "{url}: {message}"
            );
        }
    }

    #[test]
    fn read_replica_chi_danh_cho_postgres() {
        let primary = ("DATABASE_URL", "postgres://app:pw@db/app");
        let replica = ("DATABASE_READ_URL", "postgres://app:pw@replica/app");
        let config = read(&[primary, replica]).unwrap();
        assert_eq!(config.read_url.unwrap().expose(), "postgres://app:pw@replica/app");

        for pairs in [
            // SQLite không có read replica.
            vec![replica],
            vec![("DATABASE_URL", "sqlite://a.sqlite"), replica],
            // Replica phải cùng loại database.
            vec![primary, ("DATABASE_READ_URL", "sqlite://b.sqlite")],
        ] {
            let message = read(&pairs).unwrap_err();
            assert!(
                message.contains("DATABASE_READ_URL: is only for a PostgreSQL read replica"),
                "{message}"
            );
            assert!(!message.contains("pw@"), "{message}");
        }
    }

    #[test]
    fn so_ket_noi_va_thoi_gian_cho_phai_trong_khoang() {
        let config = read(&[
            ("AUTOXIDE_DATABASE_WRITE_CONNECTIONS", "3"),
            ("AUTOXIDE_DATABASE_READ_CONNECTIONS", "20"),
            ("AUTOXIDE_DATABASE_WAIT_SECONDS", "2"),
        ])
        .unwrap();
        assert_eq!((config.write_connections, config.read_connections), (3, 20));
        assert_eq!(config.wait, Duration::from_secs(2));

        let message = read(&[
            ("AUTOXIDE_DATABASE_WRITE_CONNECTIONS", "0"),
            ("AUTOXIDE_DATABASE_READ_CONNECTIONS", "many"),
            ("AUTOXIDE_DATABASE_WAIT_SECONDS", "301"),
        ])
        .unwrap_err();
        assert!(message.contains("invalid configuration (3 problems):"), "{message}");
        assert!(message.contains(
            "AUTOXIDE_DATABASE_WRITE_CONNECTIONS: must be a whole number between 1 and 1000 (got `0`)"
        ));
        assert!(
            message.contains(
                "AUTOXIDE_DATABASE_WAIT_SECONDS: must be a whole number between 1 and 300"
            )
        );
    }

    #[test]
    fn nhan_sqlite_va_postgres() {
        for (url, backend) in [
            ("sqlite://data/app.sqlite", DatabaseBackend::Sqlite),
            ("sqlite:///var/lib/autoxide/db.sqlite", DatabaseBackend::Sqlite),
            ("postgres://u:p@localhost:5432/app", DatabaseBackend::Postgres),
            ("postgresql://localhost/app", DatabaseBackend::Postgres),
        ] {
            assert_eq!(read(&[("DATABASE_URL", url)]).unwrap().url.backend(), backend, "{url}");
        }
    }

    #[test]
    fn database_khong_ho_tro_bi_tu_choi_va_khong_lo_url() {
        let message = read(&[("DATABASE_URL", "mysql://root:secret@localhost/app")]).unwrap_err();
        assert!(message.contains("DATABASE_URL: must start with `sqlite:` or `postgres://`"));
        assert!(!message.contains("secret"), "{message}");
    }

    #[test]
    fn debug_che_mat_khau() {
        let config = read(&[("DATABASE_URL", "postgres://app:s3cr3t@db:5432/app")]).unwrap();
        let printed = format!("{config:?}");
        assert!(printed.contains("postgres://app:***@db:5432/app"), "{printed}");
        assert!(!printed.contains("s3cr3t"), "{printed}");
    }

    #[test]
    fn che_mat_khau_trong_url() {
        assert_eq!(redact_password("postgres://u:secret@h:5432/db"), "postgres://u:***@h:5432/db");
        assert_eq!(redact_password("postgres://u:p@ss@h/db"), "postgres://u:***@h/db");
        // Không có mật khẩu thì giữ nguyên.
        assert_eq!(redact_password("postgres://u@h/db"), "postgres://u@h/db");
        assert_eq!(redact_password("postgres://h/db"), "postgres://h/db");
        assert_eq!(
            redact_password("sqlite://data/x.sqlite?mode=rwc"),
            "sqlite://data/x.sqlite?mode=rwc"
        );
        assert_eq!(redact_password("not a url"), "not a url");
    }

    // Mật khẩu chưa mã hoá có `/`, `?`, `#` (base64 hay có `/`), hay nằm ở tham số `password=` của query: vẫn che.
    #[test]
    fn che_mat_khau_moi_dang() {
        assert_eq!(redact_password("postgres://app:ab/cd@db/app"), "postgres://app:***@db/app");
        assert_eq!(redact_password("postgres://app:a?b#c@db/app"), "postgres://app:***@db/app");
        assert_eq!(
            redact_password("postgres://app@db/app?sslmode=require&password=s3cr3t"),
            "postgres://app@db/app?sslmode=require&password=***"
        );
        assert_eq!(
            redact_password("postgres://app:x@db/app?PassWord=s3cr3t#f"),
            "postgres://app:***@db/app?PassWord=***#f"
        );
        // `@` trong query (sau dấu `@` cuối là query, không phải tên máy), tên khoá mã hoá phần trăm.
        let leaked = redact_password("postgres://db:5432/app?user=a@b&password=s3cr3t");
        assert!(!leaked.contains("s3cr3t"), "{leaked}");
        let encoded = redact_password("postgres://app@db/app?pass%77ord=s3cr3t&sslpassword=k3y");
        assert!(!encoded.contains("s3cr3t") && !encoded.contains("k3y"), "{encoded}");
        let config = read(&[("DATABASE_URL", "postgres://app:ab/cd@db:5432/app")]);
        let printed = format!("{config:?}");
        assert!(!printed.contains("ab/cd"), "{printed}");
    }
}
