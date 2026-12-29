//! Kiểm một bản backup TRƯỚC khi restore chạm database đích: mọi lỗi có thể biết trước (bản backup của bản Autoxide mới hơn, dữ liệu của module không có trong bản này, thiếu
//! file) báo khi đích còn nguyên — chạy lại sau khi sửa cấu hình không vướng "đích đã có bảng".

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use autoxide_host::backup::{DATABASE_FILE, FILES_DIR, open_sqlite_where, table_rows};
use autoxide_kernel::database::Database;
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_kernel::unstable::module::Modules;
use serde_json::Value;

use super::backup::describe;

/// Bản sao của `database.sqlite` (trong `scratch`), đã nâng lên schema của chương trình này và đã qua mọi kiểm, cùng
/// các module tắt có bảng trong đó (chế độ "nghỉ": restore áp migration của chúng vào đích và chép cả bảng của chúng).
/// Người gọi đóng `Database` khi xong.
pub(crate) async fn open_checked(
    modules: &Modules,
    migrator: &Migrator,
    manifest: &Value,
    directory: &Path,
    scratch: &Path,
) -> Result<(Database, Vec<&'static str>, Inventory), String> {
    refuse_newer_backup(manifest, migrator)?;
    refuse_unknown_modules(manifest, migrator)?;
    // Làm trên một bản sao của file backup: migration mới hơn (nếu có) được áp dụng lên bản sao, bản backup giữ
    // nguyên. Chỉ chép đúng `database.sqlite`, KHÔNG chép file `-wal` / `-shm` nằm cạnh (backup đóng database trước
    // khi xong nên không có): lỗ hổng RUSTSEC-2026-0459 của SQLite đóng gói chỉ khai thác được qua một file `-wal` do
    // kẻ tấn công chuẩn bị. Chép TRƯỚC khi kiểm, rồi kiểm mã băm trên chính bản sao: file trong thư mục backup bị tráo
    // giữa lúc kiểm và lúc chép thì bản sao lệch mã băm, không lọt vào đích.
    let copy = scratch.join(DATABASE_FILE);
    let mut original = open_regular(&directory.join(DATABASE_FILE))
        .map_err(|error| format!("cannot read {DATABASE_FILE} of the backup: {error}"))?;
    let mut target = std::fs::File::create(&copy)
        .map_err(|error| format!("cannot read {DATABASE_FILE} of the backup: {error}"))?;
    std::io::copy(&mut original, &mut target)
        .map_err(|error| format!("cannot read {DATABASE_FILE} of the backup: {error}"))?;
    drop(target);
    let inventory = verify_with(directory, manifest, Some(&copy)).await?.inventory;
    // Kiểm số dòng trên bản sao NGUYÊN TRẠNG, trước mọi migration, rồi mới nâng nó lên schema của chương trình này.
    // `backup.json` ghi số dòng của chính file này, nên đối chiếu được với mọi bản backup (cả bản cũ, cả bản của database
    // đi sau chương trình). Đếm sau migration thì sai: data upgrade của module nguồn không có (`audit/u0001_…` tạo khoá
    // chuỗi trong bảng của kernel) thêm dòng vào bảng có trong bản backup — bản backup lành bị coi là hỏng.
    let source = open_sqlite_where(&copy, migrator, &|_, _| false).await.map_err(describe)?;
    let checked = check_rows(&manifest_rows(manifest), &source).await;
    let completed = match checked {
        Ok(()) => migrator.up_scratch(&source).await.map(|_| ()).map_err(|error| {
            format!(
                "cannot bring the backup to this version: {error}. The target database was not touched. When this asks \
                 for something to be done on an earlier version, restore the backup with that version's binary first"
            )
        }),
        Err(error) => Err(error),
    };
    if let Err(error) = completed {
        let _ = source.close().await;
        return Err(error);
    }
    // Xem CHÍNH bản sao (không phải database đang cấu hình): module tắt có bảng trong bản backup thì bảng của nó cũng
    // được restore, không bỏ lại dữ liệu.
    match modules.dormant_installed(&source).await {
        Ok(dormant) => Ok((source, dormant, inventory)),
        Err(error) => {
            let _ = source.close().await;
            Err(format!("the backup: {error}"))
        }
    }
}

/// Một bản backup đã qua [`verify`]: các file của `files/` (để restore đưa đúng các file đó vào kho) và số file có mã
/// băm đã khớp.
pub(crate) struct Verified {
    pub(crate) inventory: Inventory,
    /// Số file (cả `database.sqlite`) đã khớp SHA-256 ghi trong `backup.json`; 0: bản backup không ghi mã băm.
    pub(crate) hashed: usize,
}

/// Kiểm một bản backup trong `directory` với `backup.json` của nó (`manifest`), không mở database nào: không symlink,
/// chỉ file thường; số file và tổng byte của `files/` khớp; và SHA-256 của `database.sqlite` cùng từng file khớp mã ghi
/// trong manifest (thiếu, thừa hay lệch đều là hỏng). Lệnh `autoxide backup verify` và mọi lần restore cùng gọi hàm này,
/// trước khi chạm database đích.
pub(crate) async fn verify(directory: &Path, manifest: &Value) -> Result<Verified, String> {
    verify_with(directory, manifest, None).await
}

/// [`verify`], băm `database` (bản sao restore sẽ dùng) thay cho `database.sqlite` của thư mục khi có.
async fn verify_with(
    directory: &Path,
    manifest: &Value,
    database: Option<&Path>,
) -> Result<Verified, String> {
    // Chính `files/` và `database.sqlite` cũng không được là symlink (không chỉ các mục bên trong): đi theo thì restore
    // đọc thư mục / file nằm ngoài bản backup.
    for entry in [FILES_DIR, DATABASE_FILE] {
        let path = directory.join(entry);
        if std::fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            return Err(format!(
                "{} is a symbolic link; a backup made by `{program} backup` has none",
                path.display(),
                program = autoxide_kernel::program::name()
            ));
        }
    }
    open_regular(&directory.join(DATABASE_FILE))
        .map_err(|error| format!("cannot read {DATABASE_FILE} of the backup: {error}"))?;
    let inventory = count_files(&directory.join(FILES_DIR))?;
    let files = u64::try_from(inventory.len()).unwrap_or(u64::MAX);
    let bytes = inventory.values().fold(0u64, |sum, file| sum.saturating_add(file.len));
    let expected = manifest["files"].as_u64().unwrap_or_default();
    if files != expected {
        return Err(format!(
            "the backup lists {expected} files but {files} were found in its `{FILES_DIR}` directory"
        ));
    }
    // Tổng số byte cũng phải khớp: bản chép dở (scp / rsync ngắt) để lại đúng số file nhưng file bị cắt.
    if let Some(expected) = manifest["file_bytes"].as_u64()
        && bytes != expected
    {
        return Err(format!(
            "the backup lists {expected} bytes of files but its `{FILES_DIR}` directory holds {bytes}: it is \
             incomplete or damaged"
        ));
    }
    let database = database.map_or_else(|| directory.join(DATABASE_FILE), Path::to_path_buf);
    let hashed = check_sha256(directory, &database, manifest, &inventory).await?;
    Ok(Verified { inventory, hashed })
}

/// SHA-256 của `database` (file `database.sqlite` của bản backup, hay bản sao của nó) và mọi file của `inventory` so
/// với `sha256` của manifest; trả số file đã kiểm. Bản backup không ghi mã băm (làm trước khi có, không có khoá
/// `sha256`) thì không có gì để so: 0. Khoá có mà không phải object khác rỗng: manifest hỏng.
async fn check_sha256(
    directory: &Path,
    database: &Path,
    manifest: &Value,
    inventory: &Inventory,
) -> Result<usize, String> {
    let recorded = match manifest.get("sha256") {
        None => return Ok(0),
        Some(Value::Object(recorded)) if !recorded.is_empty() => recorded,
        Some(_) => {
            return Err(
                "`sha256` in backup.json is not a map of file checksums: the backup is damaged"
                    .to_owned(),
            );
        }
    };
    // `BTreeMap` đường dẫn → (file để mở, danh tính lúc kiểm): tra nhanh, cỡ theo số file thật (không theo manifest).
    let mut present: BTreeMap<String, (std::path::PathBuf, Option<FileIdentity>)> = BTreeMap::new();
    present.insert(DATABASE_FILE.to_owned(), (database.to_path_buf(), None));
    let files = directory.join(FILES_DIR);
    for (relative, identity) in inventory {
        let parts: Vec<String> = relative
            .components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect();
        present.insert(
            format!("{FILES_DIR}/{}", parts.join("/")),
            (files.join(relative), Some(*identity)),
        );
    }
    if let Some(missing) = recorded.keys().find(|listed| !present.contains_key(*listed)) {
        return Err(format!(
            "{} is listed in backup.json but missing from the backup: it is incomplete or damaged",
            shown(missing)
        ));
    }
    for (relative, (path, identity)) in &present {
        let Some(expected) = recorded.get(relative).and_then(Value::as_str) else {
            return Err(format!(
                "{} is in the backup but has no checksum in backup.json: the backup was changed after it was made",
                shown(relative)
            ));
        };
        let file = open_regular(path)?;
        // File mở ra phải là file lúc kiểm (cùng thiết bị, inode, cỡ), như lúc restore đưa nó vào kho.
        if let Some(identity) = identity {
            let metadata =
                file.metadata().map_err(|error| format!("{}: {error}", path.display()))?;
            if FileIdentity::of(&metadata) != *identity {
                return Err(format!(
                    "{} changed while the backup was being checked; check a copy no one else writes to",
                    path.display()
                ));
            }
        }
        let found = autoxide_host::backup::sha256_of(tokio::fs::File::from_std(file))
            .await
            .map_err(|error| format!("{}: {error}", path.display()))?;
        if found != expected {
            return Err(format!(
                "{} does not match its SHA-256 in backup.json (expected {}, found {found}): the backup is damaged; \
                 restore from another copy",
                shown(relative),
                shown(expected)
            ));
        }
    }
    Ok(present.len())
}

/// Chuỗi lấy từ `backup.json` (người ngoài có thể sửa) để in ra terminal: trong dấu `` ` ``, ký tự điều khiển được
/// thoát, nên mã ANSI không làm giả được kết quả hiển thị.
pub(crate) fn shown(text: &str) -> String {
    format!("`{}`", text.escape_debug())
}

/// Bản backup database riêng của một khách (chỉ bản 0.9 làm, `placement` trong `backup.json`): từ chối. Nó không có sổ
/// khách, nên restore như một bản cài thì mọi dòng thuộc về một khách không tồn tại.
pub(crate) fn refuse_tenant_database(manifest: &Value) -> Result<(), String> {
    let tenant_database = &manifest["placement"];
    if tenant_database.is_null() {
        return Ok(());
    }
    let name = shown(tenant_database["name"].as_str().unwrap_or("(unknown name)"));
    Err(format!(
        "this is the backup of one tenant's own database (placement {name}), made by Autoxide 0.9; this version \
         keeps every tenant in the installation's one database and cannot restore it. Restore it with the binary \
         of release 0.9.1 (`restore <directory> --placement <name>`)"
    ))
}

/// Bản backup do một bản Autoxide MỚI hơn làm (module chương trình này biết — bật hay tắt — mà có migration nó không
/// biết): từ chối. Bản backup không ghi danh sách migration thì không có gì để kiểm.
pub(crate) fn refuse_newer_backup(manifest: &Value, migrator: &Migrator) -> Result<(), String> {
    let known: BTreeSet<String> = migrator.names().into_iter().collect();
    let modules = module_names(migrator);
    let newer: Vec<&str> = listed(manifest, "migrations")
        .filter(|name| !known.contains(*name))
        .filter(|name| modules.contains(module_of(name)))
        .collect();
    if newer.is_empty() {
        return Ok(());
    }
    let shown = newer.iter().take(3).copied().collect::<Vec<_>>().join(", ");
    Err(format!(
        "this backup holds {} migration(s) this Autoxide ({}) does not know ({shown}): it was made from a \
         database migrated by a newer release (`backup.json` names the version that wrote it); restore it with \
         that release",
        newer.len(),
        env!("CARGO_PKG_VERSION"),
    ))
}

/// Bản backup có dữ liệu của module không có trong chương trình này (module viết ngoài repo chưa ghép vào, hay đã bỏ):
/// từ chối, nêu tên. Module lạ không có dòng nào thì bỏ qua được.
fn refuse_unknown_modules(manifest: &Value, migrator: &Migrator) -> Result<(), String> {
    let modules = module_names(migrator);
    let strangers: BTreeSet<&str> = listed(manifest, "migrations")
        .map(module_of)
        .filter(|module| !modules.contains(*module))
        .collect();
    let mut with_rows = BTreeSet::new();
    for table in manifest["tables"].as_array().map(Vec::as_slice).unwrap_or_default() {
        let (Some(name), Some(rows)) = (table["table"].as_str(), table["rows"].as_u64()) else {
            continue;
        };
        if rows == 0 {
            continue;
        }
        // Bảng của module `x` tên `x_…`; lấy module dài nhất khớp để `foo_bar_…` không bị nhận là của `foo`.
        let owner = strangers
            .iter()
            .copied()
            .chain(modules.iter().map(String::as_str))
            .filter(|module| name.starts_with(&format!("{module}_")))
            .max_by_key(|module| module.len());
        if let Some(owner) = owner.filter(|owner| strangers.contains(owner)) {
            with_rows.insert(owner);
        }
    }
    if with_rows.is_empty() {
        return Ok(());
    }
    Err(format!(
        "this backup holds data of modules this Autoxide does not have ({}); restore it with a build that \
         includes them",
        with_rows.into_iter().collect::<Vec<_>>().join(", ")
    ))
}

/// Số dòng `backup.json` ghi cho từng bảng của `database.sqlite`.
fn manifest_rows(manifest: &Value) -> BTreeMap<String, u64> {
    let tables = manifest["tables"].as_array().map(Vec::as_slice).unwrap_or_default();
    tables
        .iter()
        .filter_map(|table| Some((table["table"].as_str()?.to_owned(), table["rows"].as_u64()?)))
        .collect()
}

/// Bản sao `source` có đúng số dòng `expected` ở mọi bảng manifest nêu: `database.sqlite` chép dở hay bị sửa thì báo lỗi
/// trước khi chạm database đích, không báo "Restored" với dữ liệu thiếu.
async fn check_rows(expected: &BTreeMap<String, u64>, source: &Database) -> Result<(), String> {
    let tables: Vec<&str> = expected.keys().map(String::as_str).collect();
    let counted = table_rows(source, &tables).await.map_err(describe)?;
    for (table, found) in counted {
        let rows = expected.get(&table).copied().unwrap_or_default();
        // Bảng trống mà vắng hẳn không mất dữ liệu (vd bảng của module chương trình này không có, đã được bỏ qua ở
        // trên); bảng của module có mặt mà vắng thì lần chép vào đích báo, và đích được đưa về trống.
        if found.unwrap_or_default() != rows {
            let found =
                found.map_or_else(|| "no such table".to_owned(), |found| format!("{found} rows"));
            return Err(format!(
                "the backup lists {rows} rows in `{table}` but its {DATABASE_FILE} holds {found}: it is incomplete \
                 or damaged"
            ));
        }
    }
    Ok(())
}

/// Một đoạn tên trong `files/` mà kho file nhận làm khoá (chữ, số, `-`, `_`, `.`; không `.` hay `..`): tên khác thì
/// `autoxide backup` không bao giờ viết, và chỉ hỏng lúc đưa vào kho — khi database đích đã chép xong.
fn storable(part: &std::ffi::OsStr) -> bool {
    part.to_str().is_some_and(|part| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    })
}

/// Một file của bản backup lúc kiểm: thiết bị, inode và cỡ. Lúc đưa vào kho, file mở ra phải đúng file này — tráo
/// file hay thư mục (symlink ra ngoài, file khác) giữa lúc kiểm và lúc đọc thì từ chối.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileIdentity {
    device: u64,
    inode: u64,
    pub(crate) len: u64,
}

impl FileIdentity {
    pub(crate) fn of(metadata: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            FileIdentity { device: metadata.dev(), inode: metadata.ino(), len: metadata.len() }
        }
        #[cfg(not(unix))]
        {
            FileIdentity { device: 0, inode: 0, len: metadata.len() }
        }
    }
}

/// Các file thường của `files/` (đường dẫn tương đối → danh tính lúc kiểm).
pub(crate) type Inventory = std::collections::BTreeMap<std::path::PathBuf, FileIdentity>;

/// Mở file của bản backup để đọc, từ chối nếu không phải file thường. Trên unix mở bằng `O_NONBLOCK`: mở FIFO chỉ
/// đọc kiểu thường chặn mãi tới khi có bên ghi, nên một file bị tráo thành FIFO sau lúc kiểm (hay `database.sqlite` là
/// FIFO) làm restore treo; mở không chặn thì trả ngay, rồi `fstat` trên chính file đã mở loại nó. Cờ này không ảnh
/// hưởng đọc file thường.
pub(crate) fn open_regular(path: &Path) -> Result<std::fs::File, String> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let metadata = file.metadata().map_err(|error| format!("{}: {error}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!(
            "{} is not a regular file; a backup made by `{program} backup` holds only files",
            path.display(),
            program = autoxide_kernel::program::name()
        ));
    }
    Ok(file)
}

/// Mọi file thường trong `directory` (thư mục không có: rỗng). Symlink, file đặc biệt, tên không làm khoá của kho được,
/// hay đường dẫn nằm trong chỗ của bản backup theo lịch (`kernel/backups/`, bản backup không bao giờ chép nó) thì từ
/// chối.
pub(crate) fn count_files(directory: &Path) -> Result<Inventory, String> {
    let mut inventory = Inventory::new();
    let mut pending = vec![directory.to_path_buf()];
    while let Some(folder) = pending.pop() {
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("{}: {error}", folder.display())),
        };
        for entry in entries {
            let entry = entry.map_err(|error| error.to_string())?;
            let kind = entry.file_type().map_err(|error| error.to_string())?;
            if kind.is_symlink() {
                return Err(format!(
                    "{} is a symbolic link; a backup made by `{program} backup` has none",
                    entry.path().display(),
                    program = autoxide_kernel::program::name()
                ));
            }
            if !storable(&entry.file_name()) {
                return Err(format!(
                    "{}: a backup made by `{program} backup` has no file or directory with that name",
                    entry.path().display(),
                    program = autoxide_kernel::program::name()
                ));
            }
            let relative = entry
                .path()
                .strip_prefix(directory)
                .map_err(|error| error.to_string())?
                .to_path_buf();
            let key = relative.to_string_lossy().replace('\\', "/");
            if key.starts_with(autoxide_host::backup::BACKUP_PREFIX)
                || format!("{key}/") == autoxide_host::backup::BACKUP_PREFIX
            {
                return Err(format!(
                    "{}: a backup made by `{program} backup` never holds the scheduled backups (`{}`)",
                    entry.path().display(),
                    autoxide_host::backup::BACKUP_PREFIX,
                    program = autoxide_kernel::program::name()
                ));
            }
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() {
                // `DirEntry::metadata` không đi theo symlink.
                let metadata = entry.metadata().map_err(|error| error.to_string())?;
                inventory.insert(relative, FileIdentity::of(&metadata));
            } else {
                // FIFO, socket, thiết bị: đọc có thể treo mãi (lúc database đích đã ghi xong).
                return Err(format!(
                    "{} is not a regular file; a backup made by `{program} backup` holds only files",
                    entry.path().display(),
                    program = autoxide_kernel::program::name()
                ));
            }
        }
    }
    Ok(inventory)
}

/// Các chuỗi trong mảng `field` của manifest.
pub(crate) fn listed<'a>(manifest: &'a Value, field: &str) -> impl Iterator<Item = &'a str> {
    manifest[field]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(Value::as_str)
}

/// Mọi module có migration trong chương trình này, bật hay tắt (`Migrator::names` có cả module tắt).
fn module_names(migrator: &Migrator) -> BTreeSet<String> {
    migrator.names().iter().map(|name| module_of(name).to_owned()).collect()
}

fn module_of(name: &str) -> &str {
    name.split('/').next().unwrap_or(name)
}
