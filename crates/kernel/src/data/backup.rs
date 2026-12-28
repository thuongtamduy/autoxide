//! Core of the backup: the `autoxide backup` command and the scheduled backup job share THIS
//! path — one task, one way to do it.
//!
//! A backup is a file tree, readable on any machine and for every installation:
//!
//! ```text
//! backup.json       description: version, creation time, row count per table, file count, SHA-256 of every file
//! database.sqlite   data of every module, copied from SQLite or PostgreSQL
//! files/<key>       files from the storage (disk or S3), when files are copied
//! ```
//!
//! The destination is a [`BackupSink`]: a directory on the machine ([`DirectorySink`], CLI command) or a file
//! store under a prefix ([`StorageSink`], scheduled job). The database is read in one snapshot
//! (`copy_modules`), so it is consistent while the server keeps running, and NO write transaction is held on
//! the source. Files under [`BACKUP_PREFIX`] (the scheduled backups themselves) are never copied: otherwise
//! each backup would contain the previous one and grow exponentially.

pub mod scheduled;

use crate::time::Timestamp;
use futures_util::StreamExt as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use tokio::io::AsyncReadExt as _;

use crate::config::{ConfigReader, ConfigSource, DatabaseConfig};
use crate::database::Database;
use crate::error::Error;
use crate::migration::Migrator;
use crate::storage::Storage;
use crate::stream::ByteStream;
use crate::transfer::{Pace, copy_modules_paced, unowned_tables};

/// Name of the description file.
pub const MANIFEST: &str = "backup.json";
/// Name of the data file.
pub const DATABASE_FILE: &str = "database.sqlite";
/// Subdirectory that holds the files.
pub const FILES_DIR: &str = "files";
/// Version of the backup format.
pub const FORMAT: u64 = 1;
/// Storage key prefix of scheduled backups; excluded from the file copy of every backup.
pub const BACKUP_PREFIX: &str = "kernel/backups/";

/// Describes a backup (`backup.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct BackupManifest {
    pub format: u64,
    /// Autoxide version that created the backup.
    pub autoxide: String,
    pub created_at: Timestamp,
    /// Kind of source database: `sqlite` or `postgres`.
    pub source: String,
    pub tables: Vec<BackupTable>,
    pub files: u64,
    pub file_bytes: u64,
    /// Migrations applied to the source when it was backed up (`<module>/<name>`, in run order): the schema of
    /// `database.sqlite` is exactly this one, not the one of the program that wrote the backup, so the program
    /// the source ran on can restore it (an upgrade backs up before migrating). Empty in a backup that did not
    /// record them.
    #[serde(default)]
    pub migrations: Vec<String>,
    /// The placement (tenant database) this is the backup of; `None`: the main database. A restore refuses a
    /// backup meant for another database.
    #[serde(default)]
    pub placement: Option<BackupPlacement>,
    /// Backup of the main database written with `--all`: the placements backed up beside it (in
    /// `placements/<name>/`), written BEFORE this manifest, so a manifest that lists them means they are there.
    #[serde(default)]
    pub placements: Vec<String>,
    /// Tables of the source that hold rows but belong to no module this program knows (a module removed from the
    /// binary, a table made by hand), so the backup does NOT hold them. Written only when the backup was asked to
    /// leave them out ([`UnownedTables::LeaveOut`]); otherwise such tables stop the backup.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<BackupTable>,
    /// SHA-256 (lowercase hex) of every file of the backup but `backup.json`, by its path inside the backup
    /// (`database.sqlite`, `files/<key>`), so a copy damaged in storage or in transit is found before a restore relies
    /// on it. Empty in a backup made before checksums were recorded.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sha256: BTreeMap<String, String>,
}

/// What a backup does with tables that hold rows but belong to no module it copies: their schema is not in any
/// migration of this program, so the backup cannot hold them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum UnownedTables {
    /// Stop with an error that lists them: nothing is written (the default, so no data is lost unnoticed).
    #[default]
    Refuse,
    /// Back up everything else, list them in [`BackupManifest::left_out`] and log a warning.
    LeaveOut,
}

/// The placement a backup belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct BackupPlacement {
    pub id: uuid::Uuid,
    pub name: String,
}

impl BackupPlacement {
    pub fn new(id: uuid::Uuid, name: impl Into<String>) -> Self {
        BackupPlacement { id, name: name.into() }
    }
}

/// What a backup is of, written into its manifest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct BackupOf {
    /// A placement; `None`: the main database.
    pub placement: Option<BackupPlacement>,
    /// Main database with `--all`: the placements already backed up beside it.
    pub placements: Vec<String>,
    /// What to do with tables no module owns.
    pub unowned: UnownedTables,
    /// How fast the rows are copied (still one snapshot); [`Pace::FULL`] unless set.
    pub pace: Pace,
}

impl BackupOf {
    /// The main database.
    pub fn main(placements: Vec<String>) -> Self {
        BackupOf { placement: None, placements, ..BackupOf::default() }
    }

    /// A placement.
    pub fn placement(placement: BackupPlacement) -> Self {
        BackupOf { placement: Some(placement), ..BackupOf::default() }
    }

    /// The same, with `unowned` deciding what happens to tables no module owns.
    pub fn with_unowned(mut self, unowned: UnownedTables) -> Self {
        self.unowned = unowned;
        self
    }

    /// The same, copying the rows at `pace` (the scheduled backup rests between batches).
    pub fn with_pace(mut self, pace: Pace) -> Self {
        self.pace = pace;
        self
    }
}

impl BackupManifest {
    /// Total row count across all tables.
    pub fn rows(&self) -> u64 {
        self.tables.iter().map(|table| table.rows).sum()
    }
}

/// Number of rows copied for a table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct BackupTable {
    pub table: String,
    pub rows: u64,
}

/// Destination of a backup. `relative` is the path inside the backup, separated by `/`.
#[async_trait::async_trait]
pub trait BackupSink: Send + Sync {
    /// Writes `content` to `relative`; returns the number of bytes written.
    async fn put(&self, relative: &str, content: ByteStream) -> Result<u64, Error>;
}

/// Writes to a directory on the machine (the `autoxide backup` command).
#[derive(Debug, Clone)]
pub struct DirectorySink {
    root: PathBuf,
}

impl DirectorySink {
    /// The `root` directory (already exists, mode `0700`; see [`private_dir`]).
    pub fn new(root: impl Into<PathBuf>) -> Self {
        DirectorySink { root: root.into() }
    }
}

#[async_trait::async_trait]
impl BackupSink for DirectorySink {
    async fn put(&self, relative: &str, mut content: ByteStream) -> Result<u64, Error> {
        use tokio::io::AsyncWriteExt as _;
        // `relative` có thể đến từ khoá của nơi lưu file (`files/<khoá>`): khoá `../x` hay `/x` từng ghi ra ngoài
        // thư mục backup. Chỉ nhận đường dẫn tương đối gồm các tên thường.
        if !safe_relative(relative) {
            return Err(Error::internal(format!(
                "backup path `{relative}` is not a plain relative path; refused"
            )));
        }
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(io(&path))?;
        }
        let mut file = tokio::fs::File::create(&path).await.map_err(io(&path))?;
        let mut bytes = 0u64;
        while let Some(chunk) = content.next().await {
            let chunk = chunk?;
            bytes += chunk.len() as u64;
            file.write_all(&chunk).await.map_err(io(&path))?;
        }
        file.sync_all().await.map_err(io(&path))?;
        Ok(bytes)
    }
}

/// Writes to the file store under the prefix `prefix` (ending with `/`), for the scheduled job.
#[derive(Clone)]
pub struct StorageSink {
    storage: Arc<dyn Storage>,
    prefix: String,
}

impl StorageSink {
    pub fn new(storage: Arc<dyn Storage>, prefix: impl Into<String>) -> Self {
        StorageSink { storage, prefix: prefix.into() }
    }
}

impl std::fmt::Debug for StorageSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StorageSink").field("prefix", &self.prefix).finish_non_exhaustive()
    }
}

#[async_trait::async_trait]
impl BackupSink for StorageSink {
    async fn put(&self, relative: &str, content: ByteStream) -> Result<u64, Error> {
        self.storage.put(&format!("{}{relative}", self.prefix), content).await
    }
}

/// Creates a backup of `database` in `sink`: the tables of `modules` and every file of `files` (if any) except
/// [`BACKUP_PREFIX`]. Tables that hold rows but belong to none of `modules` stop the backup
/// ([`UnownedTables::Refuse`]; [`write_backup_of`] can leave them out instead). The copy gets exactly the migrations applied to `database` (not the newer ones of
/// `migrator`), so a database that is behind is backed up as it is, and its own program can restore it. `scratch` is a temporary directory used to
/// build the SQLite file before pushing it to `sink` (needs free space about the size of the database): it must
/// NOT exist yet — the function creates it itself, private ([`new_private_dir`]), refuses a path that already
/// exists, and cleans it up, even on error.
pub async fn write_backup(
    database: &Database,
    migrator: &Migrator,
    modules: &[&str],
    files: Option<Arc<dyn Storage>>,
    sink: &dyn BackupSink,
    scratch: &Path,
) -> Result<BackupManifest, Error> {
    write_backup_of(database, migrator, modules, files, sink, scratch, BackupOf::default()).await
}

/// Like [`write_backup`], recording in the manifest which database it is the backup of.
pub async fn write_backup_of(
    database: &Database,
    migrator: &Migrator,
    modules: &[&str],
    files: Option<Arc<dyn Storage>>,
    sink: &dyn BackupSink,
    scratch: &Path,
    of: BackupOf,
) -> Result<BackupManifest, Error> {
    // Bảng có dữ liệu mà không module nào của bản backup sở hữu: bản backup không dựng được schema của nó (không có
    // migration), nên mặc định dừng trước khi ghi gì — báo rõ bảng nào, thay vì "thành công" mà thiếu dữ liệu.
    let unowned = unowned_tables(database, modules)
        .await
        .map_err(|error| Error::internal(error.to_string()))?;
    if !unowned.is_empty() {
        let listed = unowned
            .iter()
            .map(|table| format!("{} ({} rows)", table.table, table.rows))
            .collect::<Vec<_>>()
            .join(", ");
        match of.unowned {
            UnownedTables::Refuse => {
                return Err(Error::internal(format!(
                    "these tables hold rows but belong to no module of this program, so a backup cannot hold \
                     them: {listed}. Install the program that has their module (a turned-off module is backed up \
                     too), drop the tables if their data is not needed, or back up without them \
                     (`--leave-out-unowned` of `{program} backup` or `{program} upgrade`)",
                    program = crate::program::name()
                )));
            }
            UnownedTables::LeaveOut => {
                tracing::warn!(tables = %listed, "backup leaves out tables that belong to no module");
            }
        }
    }
    // Tạo mới, không nhận thư mục (hay symlink) có sẵn: ở thư mục tạm dùng chung, người khác trên cùng máy có thể
    // tạo trước đường dẫn này để đọc bản sao database hay tráo file. Lỗi ở đây thì KHÔNG dọn: thư mục không phải
    // của mình.
    new_private_dir(scratch).map_err(io(scratch))?;
    // Bản sao database (đủ hash mật khẩu, secret) nằm trong `scratch`: dọn cả khi future bị huỷ giữa chừng (hết giờ
    // job, máy chủ tắt), không chỉ khi chạy hết.
    let mut cleanup = RemoveOnDrop(Some(scratch.to_path_buf()));
    let result = async {
        let path = scratch.join(DATABASE_FILE);
        let migrations: Vec<String> = migrator
            .status(database)
            .await
            .map_err(|error| Error::internal(error.to_string()))?
            .into_iter()
            .filter(|state| state.applied)
            .map(|state| format!("{}/{}", state.module, state.name))
            .collect();
        let applied: std::collections::BTreeSet<&str> =
            migrations.iter().map(String::as_str).collect();
        let copy = open_sqlite_where(&path, migrator, &|module, name| {
            applied.contains(format!("{module}/{name}").as_str())
        })
        .await?;
        // `backup.json` ghi đúng những gì bản sao có (không phải mọi thứ của nguồn): migration của module mà bản
        // sao bỏ qua (module đang tắt) không được liệt kê như thể có.
        let held = migrator.status(&copy).await;
        let tables = copy_modules_paced(database, &copy, modules, of.pace).await;
        // Đóng trước khi đọc file: mọi trang đã nằm trong file chính, không còn file `-wal`.
        copy.close().await?;
        let tables = tables.map_err(|error| Error::internal(error.to_string()))?;
        let migrations: Vec<String> = held
            .map_err(|error| Error::internal(error.to_string()))?
            .into_iter()
            .filter(|state| state.applied)
            .map(|state| format!("{}/{}", state.module, state.name))
            .collect();
        let mut sha256 = BTreeMap::new();
        put_hashed(sink, DATABASE_FILE, read_file(path).await?, &mut sha256).await?;
        let (count, bytes) = match files {
            Some(storage) => copy_files(storage.as_ref(), sink, &mut sha256).await?,
            None => (0, 0),
        };
        let manifest = BackupManifest {
            format: FORMAT,
            autoxide: env!("CARGO_PKG_VERSION").to_owned(),
            created_at: Timestamp::now(),
            source: format!("{:?}", database.backend()).to_lowercase(),
            tables: tables
                .iter()
                .map(|table| BackupTable { table: table.table.clone(), rows: table.rows })
                .collect(),
            files: count,
            file_bytes: bytes,
            migrations,
            placement: of.placement,
            placements: of.placements,
            left_out: unowned
                .into_iter()
                .map(|table| BackupTable { table: table.table, rows: table.rows })
                .collect(),
            sha256,
        };
        let text = serde_json::to_vec_pretty(&manifest).map_err(Error::internal)?;
        let stream = futures_util::stream::once(async move { Ok(bytes::Bytes::from(text)) });
        sink.put(MANIFEST, stream.boxed()).await?;
        Ok(manifest)
    }
    .await;
    cleanup.0 = None;
    let _ = tokio::fs::remove_dir_all(scratch).await;
    result
}

// Xoá thư mục khi bị bỏ (`Drop`): future của Rust bị huỷ thì không chạy tiếp dòng nào, chỉ chạy `Drop` của các biến
// đang giữ — nên việc dọn khi huỷ phải nằm ở đây. Đường thường đặt `None` rồi tự xoá bằng hàm async.
struct RemoveOnDrop(Option<PathBuf>);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        if let Some(path) = self.0.take()
            && let Err(error) = std::fs::remove_dir_all(&path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(path = %path.display(), %error, "could not remove the temporary backup directory");
        }
    }
}

// Đường dẫn tương đối chỉ gồm tên thường (không rỗng, không `.`/`..`, không gốc, không `\`).
fn safe_relative(relative: &str) -> bool {
    !relative.is_empty()
        && !relative.contains('\\')
        && relative.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
        && Path::new(relative)
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_)))
}

/// Writes `content` to `relative` of `sink`, recording the SHA-256 of the bytes written in `sha256`; returns the number
/// of bytes.
async fn put_hashed(
    sink: &dyn BackupSink,
    relative: &str,
    content: ByteStream,
    sha256: &mut BTreeMap<String, String>,
) -> Result<u64, Error> {
    // Băm ngay trên luồng đang ghi (không đọc lại đích): bản backup trên S3 không phải tải về để băm. `Arc<Mutex<…>>`:
    // luồng được chuyển (move) cho bên ghi, nên bộ băm phải dùng chung giữa luồng và hàm này.
    let hasher = Arc::new(Mutex::new(Sha256::new()));
    let feeding = hasher.clone();
    let content = content
        .inspect(move |chunk| {
            if let Ok(bytes) = chunk {
                feeding.lock().unwrap_or_else(PoisonError::into_inner).update(bytes);
            }
        })
        .boxed();
    let written = sink.put(relative, content).await?;
    let digest = std::mem::take(&mut *hasher.lock().unwrap_or_else(PoisonError::into_inner));
    sha256.insert(relative.to_owned(), hex(&digest.finalize()));
    Ok(written)
}

/// SHA-256 (lowercase hex) of everything `reader` yields, read in 64 KiB chunks: what [`BackupManifest::sha256`]
/// records for a file. Takes an opened file (not a path), so the caller checks what it opened.
pub async fn sha256_of(
    mut reader: impl tokio::io::AsyncRead + Unpin,
) -> Result<String, std::io::Error> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Copies every file of `storage` (except [`BACKUP_PREFIX`]) into `files/` of `sink`, recording their SHA-256.
async fn copy_files(
    storage: &dyn Storage,
    sink: &dyn BackupSink,
    sha256: &mut BTreeMap<String, String>,
) -> Result<(u64, u64), Error> {
    let mut files = 0;
    let mut bytes = 0;
    for key in storage.keys().await? {
        if key.starts_with(BACKUP_PREFIX) {
            continue;
        }
        // File bị xoá trong lúc backup: bỏ qua.
        let Some(stored) = storage.get(&key).await? else { continue };
        bytes += put_hashed(sink, &format!("{FILES_DIR}/{key}"), stored.content, sha256).await?;
        files += 1;
    }
    Ok((files, bytes))
}

/// The SQLite file at `path` (created if missing), with every migration of `migrator` applied.
pub async fn open_sqlite(path: &Path, migrator: &Migrator) -> Result<Database, Error> {
    open_sqlite_where(path, migrator, &|_, _| true).await
}

/// Like [`open_sqlite`], with only the migrations `wanted(module, name)` accepts.
pub async fn open_sqlite_where(
    path: &Path,
    migrator: &Migrator,
    wanted: &(dyn Fn(&str, &str) -> bool + Sync),
) -> Result<Database, Error> {
    // Đường dẫn là chữ thô, URL thì được giải mã `%XX` và cắt ở `?`.
    let location = path.display().to_string().replace('%', "%25").replace('?', "%3F");
    let url = format!("sqlite://{location}?mode=rwc");
    let source = ConfigSource::from_pairs([("DATABASE_URL", url.as_str())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let (config, _) =
        reader.finish(config).map_err(|errors| Error::internal(errors.to_string()))?;
    let database =
        Database::connect(&config).await.map_err(|error| Error::internal(error.to_string()))?;
    if let Err(error) = migrator.up_where(&database, wanted).await {
        let _ = database.close().await;
        return Err(Error::internal(error.to_string()));
    }
    Ok(database)
}

/// The row count of each table of `tables` in `database` (read on the main connection), `None` for a table that
/// does not exist there: a restore checks a backup's `database.sqlite` against `backup.json` with it.
pub async fn table_rows(
    database: &Database,
    tables: &[&str],
) -> Result<Vec<(String, Option<u64>)>, Error> {
    let connection = database.fresh_connection();
    let existing = crate::transfer::all_tables(connection)
        .await
        .map_err(|error| Error::internal(error.to_string()))?;
    let mut counted = Vec::with_capacity(tables.len());
    for table in tables {
        let rows = if existing.iter().any(|name| name == table) {
            Some(
                crate::transfer::count(connection, table)
                    .await
                    .map_err(|error| Error::internal(error.to_string()))?,
            )
        } else {
            None
        };
        counted.push(((*table).to_owned(), rows));
    }
    Ok(counted)
}

/// Creates the directory `path` (and its parents) and, on Unix, lets only its owner read / write / open it
/// (`0700`). A backup contains password hashes, webhook secrets, MFA and, when stored in the database, signing
/// keys: other users on the same machine must not read it. Locking the directory is enough: files
/// inside cannot be opened through a locked directory.
pub fn private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Creates the NEW directory `path` (its parent must exist), on Unix with mode `0700` from the start (no moment
/// where others can open it). Unlike [`private_dir`] it fails when `path` already exists — directory, file or
/// symlink — so a scratch directory in a shared temporary folder cannot be planted in advance by another user.
pub fn new_private_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    {
        std::fs::DirBuilder::new().create(path)
    }
}

/// Content of the file `path` as a stream, read in 64 KiB chunks.
pub async fn read_file(path: PathBuf) -> Result<ByteStream, Error> {
    let file = tokio::fs::File::open(&path).await.map_err(io(&path))?;
    let stream = futures_util::stream::unfold(Some(file), |file| async move {
        let mut file = file?;
        let mut buffer = vec![0u8; 64 * 1024];
        match file.read(&mut buffer).await {
            Ok(0) => None,
            Ok(read) => {
                buffer.truncate(read);
                Some((Ok(bytes::Bytes::from(buffer)), Some(file)))
            }
            Err(error) => Some((Err(Error::internal(error.to_string())), None)),
        }
    });
    Ok(stream.boxed())
}

/// I/O error with the path attached.
fn io(path: &Path) -> impl Fn(std::io::Error) -> Error + '_ {
    move |error| Error::internal(format!("{}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duong_dan_backup_chi_nhan_ten_thuong() {
        for good in ["database.sqlite", "files/a/b.png", "files/t1/ảnh 1.jpg"] {
            assert!(safe_relative(good), "{good}");
        }
        for bad in [
            "",
            "/etc/x",
            "../x",
            "files/../../x",
            "files//x",
            "files/./x",
            "files\\..\\x",
            "files/",
        ] {
            assert!(!safe_relative(bad), "{bad}");
        }
    }

    #[tokio::test]
    async fn bam_luong_dang_ghi_khop_bam_doc_lai_file() {
        let base = std::env::temp_dir().join(format!("autoxide-hash-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&base).unwrap();
        let sink = DirectorySink::new(&base);
        let chunks = [bytes::Bytes::from_static(b"hello "), bytes::Bytes::from_static(b"backup")];
        let stream = futures_util::stream::iter(chunks.map(Ok)).boxed();
        let mut sums = BTreeMap::new();
        assert_eq!(put_hashed(&sink, "files/a", stream, &mut sums).await.unwrap(), 12);
        // `printf 'hello backup' | sha256sum`
        let expected = "f2dfa540bf318617061062c6fe0936fe39076a64a432ea9c94d181ded01d04ec";
        assert_eq!(sums["files/a"], expected);
        let file = tokio::fs::File::open(base.join("files/a")).await.unwrap();
        assert_eq!(sha256_of(file).await.unwrap(), expected);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[tokio::test]
    async fn directory_sink_tu_choi_khoa_thoat_ra_ngoai() {
        let base = std::env::temp_dir().join(format!("autoxide-sink-{}", uuid::Uuid::now_v7()));
        let root = base.join("backup");
        std::fs::create_dir_all(&root).unwrap();
        let sink = DirectorySink::new(&root);
        let stream =
            || futures_util::stream::once(async { Ok(bytes::Bytes::from_static(b"x")) }).boxed();

        assert!(sink.put("files/../../escaped", stream()).await.is_err());
        assert!(!base.join("escaped").exists());
        assert_eq!(sink.put("files/ok", stream()).await.unwrap(), 1);
        assert!(root.join("files/ok").exists());
        std::fs::remove_dir_all(&base).unwrap();
    }
}
