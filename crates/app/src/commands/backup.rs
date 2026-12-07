//! Lệnh `autoxide backup` và `autoxide restore`.
//!
//! Bản backup là một thư mục, đọc được trên mọi máy và cho mọi cách cài:
//!
//! ```text
//! <thư mục>/backup.json       mô tả: phiên bản, lúc tạo, số dòng mỗi bảng, số file
//! <thư mục>/database.sqlite   dữ liệu mọi module, chép từ SQLite hay PostgreSQL
//! <thư mục>/files/<khoá>      mọi file từ nơi lưu (ổ đĩa hay S3)
//! ```
//!
//! Database được đọc trong một snapshot nên nhất quán dù máy chủ đang chạy; file được
//! chép sau database. Restore chỉ nhận một database mới, trống.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use autoxide_host::transfer::{CopiedTable, copy_modules};
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::unstable::storage::Storage;

use super::{report_failure, report_invalid_configuration, run_with_observability};
use crate::runtime::{self, Migrations};
use crate::settings::{self, Settings};
use crate::startup::LOCK_WAIT;
use autoxide_host::migration::MigrationLock;

pub(crate) use super::backup_format::read_manifest;
use autoxide_host::backup::{self, FILES_DIR, MANIFEST, new_private_dir, private_dir, read_file};

use super::backup_checks::{open_checked, placements_to_restore};

#[derive(Debug, Clone, clap::Args)]
pub struct BackupArguments {
    /// Directory to write the backup into; created when missing, must be empty.
    directory: PathBuf,
    /// Also back up every tenant database (placement), and its own file storage, into
    /// `placements/<name>/` of the directory (multi-tenant mode).
    #[arg(long)]
    all: bool,
}

#[derive(Debug, Clone, clap::Args)]
pub struct RestoreArguments {
    /// Directory made by `autoxide backup` (for `--placement`: one made with `--all`, or its
    /// `placements/<name>/`).
    directory: PathBuf,
    /// Restore the backup of this tenant database (placement) into that same placement, whose database
    /// must be empty again, instead of the main database; the files go to its own file storage, or the
    /// shared one.
    #[arg(long)]
    placement: Option<String>,
}

pub fn backup(arguments: &BackupArguments) -> ExitCode {
    let settings = match settings::load() {
        Ok(settings) => settings,
        Err(errors) => return report_invalid_configuration(&errors),
    };
    let config = settings.config.clone();
    finish(run_with_observability(
        &config,
        run_backup(settings, arguments.directory.clone(), arguments.all),
    ))
}

pub fn restore(arguments: &RestoreArguments) -> ExitCode {
    let settings = match settings::load() {
        Ok(settings) => settings,
        Err(errors) => return report_invalid_configuration(&errors),
    };
    let config = settings.config.clone();
    let directory = arguments.directory.clone();
    match arguments.placement.clone() {
        Some(name) => finish(run_with_observability(
            &config,
            super::backup_placements::restore_placement(settings, directory, name),
        )),
        None => finish(run_with_observability(&config, run_restore(settings, directory))),
    }
}

fn finish(outcome: Result<String, String>) -> ExitCode {
    match outcome {
        Ok(report) => {
            print!("{report}");
            ExitCode::SUCCESS
        }
        Err(error) => report_failure(&error),
    }
}

/// Tạo bản backup trong `directory`; trả nội dung in ra. Lõi nằm ở `autoxide_host::backup`, dùng
/// chung với job backup theo lịch.
pub(crate) async fn run_backup(
    settings: Settings,
    directory: PathBuf,
    all: bool,
) -> Result<String, String> {
    run_backup_of(super::command_pools(settings), directory, all, None).await
}

/// Như [`run_backup`]; `only` (với `all`): chỉ sao lưu các placement có tên trong đó — `autoxide upgrade` bỏ qua
/// placement không còn migration chờ. Database chính luôn được sao lưu.
pub(crate) async fn run_backup_of(
    settings: Settings,
    directory: PathBuf,
    all: bool,
    only: Option<&std::collections::BTreeSet<String>>,
) -> Result<String, String> {
    // Đường dẫn tuyệt đối: người chạy trong container phải thấy bản backup nằm ở ĐÂU.
    let directory = absolute(&directory);
    prepare_directory(&directory)?;
    if let Some(warning) = container_warning(&directory) {
        eprintln!("autoxide: warning: {warning}");
    }
    // Không đòi database đủ migration: backup trước khi nâng cấp là lúc database còn ở bản cũ. Bản backup giữ đúng
    // schema của nguồn, nên chương trình của bản đó restore được.
    let runtime = runtime::start(settings, Migrations::Ignore).await?;
    let result = async {
        let behind = migrations_behind(
            &runtime.modules.migrator().map_err(|error| error.to_string())?,
            &runtime.database,
        )
        .await?;
        let names = runtime.modules.names();
        // `--all`: các placement trước, manifest của database chính SAU CÙNG kèm danh sách placement — manifest chính
        // có mặt nghĩa là mọi placement nó nêu đã xong.
        let (mut placements_text, placements) = if all {
            super::backup_placements::write_all(&runtime, &names, &directory, only).await.map_err(|error| {
                // Manifest chính chưa ghi: thư mục không phải bản backup trọn, restore sẽ từ chối nó.
                format!(
                    "{error}. The backup is incomplete ({} has no {MANIFEST}): remove the directory and run \
                     the command again",
                    directory.display()
                )
            })?
        } else {
            (skipped_placements(runtime.modules.tenancy().as_ref()).await?, Vec::new())
        };
        let scratch =
            std::env::temp_dir().join(format!("autoxide-backup-{}", uuid::Uuid::now_v7()));
        // Module tắt có bảng ở database chính (chế độ "nghỉ"): bản backup mang theo bảng của nó.
        let (migrator, copied) = with_dormant(&runtime.modules, &runtime.database, &names).await?;
        let manifest = backup::write_backup_of(
            &runtime.database,
            &migrator,
            &copied,
            file_store(&runtime),
            &backup::DirectorySink::new(&directory),
            &scratch,
            backup::BackupOf::main(placements),
        )
        .await
        .map_err(describe)?;
        let mut text = format!(
            "Backed up {} rows in {} tables and {} files ({}).\n",
            manifest.rows(),
            manifest.tables.len(),
            manifest.files,
            directory.display()
        );
        if behind > 0 {
            text.push_str(&format!(
                "Note: the database is {behind} migration(s) behind this program, and the backup keeps it that \
                 way: restore it with the release the database runs, or this one.\n"
            ));
        }
        text.push_str(&std::mem::take(&mut placements_text));
        Ok(text)
    }
    .await;
    let _ = runtime.close().await;
    result
}

/// Nơi lưu file chung: của `files` đang bật, hay của `files` "nghỉ" tự mở từ cấu hình (chế độ "nghỉ") — bảng của
/// `files` tắt vẫn đi theo bản backup, nên nội dung file cũng phải đi theo.
pub(crate) fn file_store(runtime: &runtime::Runtime) -> Option<Arc<dyn Storage>> {
    runtime
        .modules
        .api::<dyn Storage>()
        .or_else(|| runtime.modules.tenancy().and_then(|registry| registry.shared_storage()))
}

/// Migrator và danh sách module để chép `database`: module đang bật (`names`) cùng module tắt mà `database` có bảng
/// (chế độ "nghỉ") — bảng của chúng đi theo bản chép, không bỏ lại dữ liệu.
pub(crate) async fn with_dormant<'a>(
    modules: &autoxide_kernel::unstable::module::Modules,
    database: &Database,
    names: &[&'a str],
) -> Result<(autoxide_kernel::unstable::migration::Migrator, Vec<&'a str>), String> {
    let dormant = modules.dormant_installed(database).await.map_err(describe)?;
    let migrator = modules.migrator_with(&dormant).map_err(|error| error.to_string())?;
    let mut all = names.to_vec();
    all.extend(dormant);
    Ok((migrator, all))
}

/// Số migration của chương trình này chưa áp dụng vào `database`. Database đã được một bản Autoxide MỚI hơn
/// migrate (có migration chương trình này không biết): báo rõ thay vì lỗi nội bộ.
pub(crate) async fn migrations_behind(
    migrator: &autoxide_kernel::unstable::migration::Migrator,
    database: &Database,
) -> Result<usize, String> {
    match migrator.status(database).await {
        // Không có bảng nào của Autoxide: thường là `DATABASE_URL` sai (SQLite tạo một file mới, trống). Bản backup
        // "0 dòng" với mã thoát 0 dễ bị tưởng là đã có bản backup.
        Ok(states) if !states.is_empty() && states.iter().all(|state| !state.applied) => Err(
            "the database has no Autoxide tables, so there is nothing to back up; check `DATABASE_URL` (or the \
             placement's address)"
                .to_owned(),
        ),
        Ok(states) => Ok(states.iter().filter(|state| !state.applied).count()),
        Err(error) if error.is_from_newer_program() => Err(format!(
            "the database was migrated by a newer Autoxide than this one ({}); back it up with that version",
            env!("CARGO_PKG_VERSION")
        )),
        Err(error) => Err(error.to_string()),
    }
}

/// Chế độ `multi`: backup chỉ chép database chính (sổ khách và khách trên placement chung) và mọi
/// file ở nơi lưu chung; database riêng của placement khác và nơi lưu file riêng của placement KHÔNG
/// được chép (bước 39 làm đủ). Trả lời cảnh báo để in
/// (rỗng khi không có placement nào khác), và ghi log.
async fn skipped_placements(
    registry: Option<&autoxide_kernel::unstable::tenancy::DatabaseRegistry>,
) -> Result<String, String> {
    let Some(registry) = registry else { return Ok(String::new()) };
    if registry.mode() != autoxide_kernel::unstable::tenancy::TenancyMode::Multi {
        return Ok(String::new());
    }
    let others: Vec<String> = registry
        .databases()
        .await
        .map_err(describe)?
        .into_iter()
        .filter(|(id, _, _)| *id != autoxide_kernel::unstable::tenancy::MAIN_PLACEMENT)
        .map(|(_, name, _)| name)
        .collect();
    if others.is_empty() {
        return Ok(String::new());
    }
    tracing::warn!(placements = others.join(","), "backup does not copy dedicated placements");
    Ok(format!(
        "WARNING: only the main database was copied. The databases of these placements were NOT: \
         {}. Run `autoxide backup --all` to back them up too, with their own file storage.\n",
        others.join(", ")
    ))
}

/// Đưa bản backup trong `directory` vào database (mới, trống) và nơi lưu file đang cấu
/// hình; trả nội dung in ra. Mọi kiểm làm trên bản sao TRƯỚC khi chạm đích: lỗi biết trước thì đích
/// còn nguyên, sửa cấu hình rồi chạy lại được. Lỗi sau khi đã migrate đích (chép, đưa file): đích được đưa về
/// trống (gỡ mọi migration), nên chạy lại lệnh là đủ.
pub(crate) async fn run_restore(settings: Settings, directory: PathBuf) -> Result<String, String> {
    let settings = super::command_pools(settings);
    let manifest = read_manifest(&directory).await?;
    if let Some(name) = manifest["placement"]["name"].as_str() {
        return Err(format!(
            "this is the backup of placement `{name}`, not of the main database; restore it with \
             `autoxide restore <directory> --placement {name}`"
        ));
    }
    let migrator = settings.modules.migrator().map_err(|error| error.to_string())?;
    let target = Database::connect(&settings.config.database).await.map_err(|e| e.to_string())?;
    let empty = refuse_non_empty(&migrator, &target, "the database").await;
    let _ = target.close().await;
    empty?;

    let scratch = std::env::temp_dir().join(format!("autoxide-restore-{}", uuid::Uuid::now_v7()));
    new_private_dir(&scratch).map_err(|error| error.to_string())?;
    let result = async {
        let (source, dormant) =
            open_checked(&settings.modules, &migrator, &manifest, &directory, &scratch).await?;
        let expected = super::backup_checks::expected_rows(&manifest, &migrator);
        // Giữ lock migration của đích suốt lượt: một máy chủ khởi động trên database đó (hay một lệnh restore khác)
        // không migrate nó xen giữa lúc migrate và lúc chép.
        let restored = match MigrationLock::acquire(&settings.config.database, LOCK_WAIT).await {
            Ok(lock) => {
                let restored =
                    restore_checked(settings, &dormant, &source, &directory, expected.as_ref())
                        .await;
                if let Err(error) = lock.release().await {
                    tracing::warn!(error = %error, "cannot release the migration lock");
                }
                restored
            }
            Err(error) => Err(error.to_string()),
        };
        let _ = source.close().await;
        let (tables, files) = restored?;
        let mut text = summary("Restored", &tables, files, &directory);
        text.push_str(&placements_to_restore(&manifest));
        Ok(text)
    }
    .await;
    let _ = std::fs::remove_dir_all(&scratch);
    result
}

/// Bản sao đã qua kiểm: migrate database đích (cả module tắt `dormant` có bảng trong bản backup), chép dữ liệu, đưa
/// file vào nơi lưu. Gọi khi giữ lock migration của đích. Lỗi sau khi đã migrate: gỡ mọi migration của đích (về
/// trống) rồi báo lỗi gốc; gỡ cũng lỗi thì báo cả hai và cách làm.
async fn restore_checked(
    settings: Settings,
    dormant: &[&'static str],
    source: &Database,
    directory: &Path,
    expected: Option<&std::collections::BTreeMap<String, u64>>,
) -> Result<(Vec<CopiedTable>, u64), String> {
    let migrator = settings.modules.migrator_with(dormant).map_err(|error| error.to_string())?;
    let config = settings.config.database.clone();
    let target = Database::connect(&config).await.map_err(|e| e.to_string())?;
    // Kiểm lại khi đã giữ lock (lần kiểm trước lock chỉ để báo sớm).
    let empty = refuse_non_empty(&migrator, &target, "the database").await;
    let migrated = match empty {
        Ok(()) => migrator.up(&target).await.map_err(|error| error.to_string()),
        Err(error) => {
            let _ = target.close().await;
            return Err(error);
        }
    };
    let _ = target.close().await;
    let restored = match migrated {
        Ok(_) => fill(settings, dormant, source, directory, expected).await,
        Err(error) => Err(error),
    };
    let Err(error) = restored else { return restored };
    let target = Database::connect(&config).await.map_err(|e| format!("{error}; {e}"))?;
    let emptied = autoxide_host::migration::rollback(&migrator, &target, &|_, _| false).await;
    let _ = target.close().await;
    Err(match emptied {
        Ok(_) => format!(
            "{error}. The database was emptied again; fix the cause and run the command again (files already \
             copied to the file storage are overwritten by the next run)"
        ),
        Err(undo) => format!(
            "{error}. Emptying the database again failed too ({undo}): drop and recreate it, then run the \
             command again"
        ),
    })
}

/// Chép dữ liệu và file của bản sao `source` vào database đích đã migrate.
async fn fill(
    settings: Settings,
    dormant: &[&'static str],
    source: &Database,
    directory: &Path,
    expected: Option<&std::collections::BTreeMap<String, u64>>,
) -> Result<(Vec<CopiedTable>, u64), String> {
    let runtime = runtime::start(settings, Migrations::RequireApplied).await?;
    let restored = async {
        let mut names = runtime.modules.names();
        names.extend(dormant.iter().copied());
        let tables = copy_modules(source, &runtime.database, &names)
            .await
            .map_err(|error| error.to_string())?;
        super::backup_checks::check_rows(expected, &tables)?;
        let files = match file_store(&runtime) {
            Some(storage) => load_all_or_none(storage, &directory.join(FILES_DIR)).await?,
            None => 0,
        };
        Ok::<_, String>((tables, files))
    }
    .await;
    let _ = runtime.close().await;
    restored
}

/// Restore chỉ nhận database chưa có bảng nào của Autoxide.
pub(crate) async fn refuse_non_empty(
    migrator: &autoxide_kernel::unstable::migration::Migrator,
    target: &Database,
    what: &str,
) -> Result<(), String> {
    let states = migrator.status(target).await.map_err(|error| error.to_string())?;
    if states.iter().any(|state| state.applied) {
        return Err(format!(
            "{what} already has Autoxide tables; restore into a new, empty database"
        ));
    }
    Ok(())
}

pub(crate) fn summary(verb: &str, tables: &[CopiedTable], files: u64, directory: &Path) -> String {
    let directory = absolute(directory);
    let directory = directory.as_path();
    let rows: u64 = tables.iter().map(|table| table.rows).sum();
    format!(
        "{verb} {rows} rows in {} tables and {files} files ({}).\n",
        tables.len(),
        directory.display()
    )
}

/// Đường dẫn tuyệt đối (không cần thư mục tồn tại); không đổi được thì giữ nguyên.
fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Thư mục đích phải chưa có hoặc trống.
pub(crate) fn prepare_directory(directory: &Path) -> Result<(), String> {
    if directory.exists() {
        let mut entries =
            std::fs::read_dir(directory).map_err(|error| describe_io(directory, &error))?;
        if entries.next().is_some() {
            return Err(format!(
                "{} is not empty; back up into a new or empty directory",
                directory.display()
            ));
        }
    }
    private_dir(directory).map_err(|error| describe_io(directory, &error))
}

/// Lỗi ghi/đọc thư mục; lỗi quyền (`os error 13`) kèm cách sửa, vì người dùng container hay
/// gặp: image chạy bằng user không phải root (10001) nên không ghi được vào thư mục của root.
fn describe_io(directory: &Path, error: &std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::PermissionDenied {
        return format!(
            "{}: permission denied. The user running autoxide (in the container image: uid \
             10001) must be able to write there: create the directory first and give it to that \
             user (`mkdir -p <dir> && sudo chown 10001 <dir>`), or choose another directory",
            directory.display()
        );
    }
    format!("{}: {error}", directory.display())
}

/// Cảnh báo (không chặn) khi chạy trong container mà `directory` nằm cùng thiết bị với `/`:
/// bản backup sẽ nằm trong lớp ghi của container và mất khi container bị xoá.
fn container_warning(directory: &Path) -> Option<String> {
    let in_container =
        Path::new("/.dockerenv").exists() || Path::new("/run/.containerenv").exists();
    let on_root = same_device(directory, Path::new("/"))?;
    warn_unmounted(in_container, on_root, directory)
}

/// Phần quyết định của [`container_warning`], tách ra để test không cần container thật.
fn warn_unmounted(in_container: bool, on_root_device: bool, directory: &Path) -> Option<String> {
    (in_container && on_root_device).then(|| {
        format!(
            "{} is inside the container's own filesystem, not on a volume or bind mount; the \
             backup is lost when the container is removed. Mount a volume (for example \
             `-v \"$PWD/backups:/backups\"`) and back up into it",
            directory.display()
        )
    })
}

/// `a` và `b` cùng thiết bị? `None` khi không xác định được (hệ không phải Unix, hay lỗi đọc).
#[cfg(unix)]
fn same_device(a: &Path, b: &Path) -> Option<bool> {
    use std::os::unix::fs::MetadataExt as _;
    Some(std::fs::metadata(a).ok()?.dev() == std::fs::metadata(b).ok()?.dev())
}

#[cfg(not(unix))]
fn same_device(_: &Path, _: &Path) -> Option<bool> {
    None
}

/// Đưa mọi file của `directory` (thư mục `files/` của bản backup) vào nơi lưu, theo thứ tự tên; trả số file. Hỏng giữa
/// chừng: xoá các file lượt này đã đưa vào (không để file mồ côi trong kho), rồi báo lỗi.
pub(crate) async fn load_all_or_none(
    storage: Arc<dyn Storage>,
    directory: &Path,
) -> Result<u64, String> {
    let mut written = Vec::new();
    match load_files(&storage, directory, &mut written).await {
        Ok(files) => Ok(files),
        Err(error) => {
            for key in &written {
                if let Err(undo) = storage.delete(key).await {
                    tracing::warn!(key = %key, error = %undo, "cannot remove a file of a failed restore");
                }
            }
            Err(error)
        }
    }
}

/// Đưa file của `directory` vào nơi lưu, theo thứ tự tên (file trước thư mục con), ghi khoá đã đưa vào `written`.
async fn load_files(
    storage: &Arc<dyn Storage>,
    directory: &Path,
    written: &mut Vec<String>,
) -> Result<u64, String> {
    let mut files = 0;
    let mut pending = vec![directory.to_path_buf()];
    while let Some(folder) = pending.pop() {
        let mut entries = match tokio::fs::read_dir(&folder).await {
            Ok(entries) => entries,
            // Bản backup không có file nào.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("{}: {error}", folder.display())),
        };
        let mut listed = Vec::new();
        while let Some(entry) = entries.next_entry().await.map_err(|error| error.to_string())? {
            let kind = entry.file_type().await.map_err(|error| error.to_string())?;
            listed.push((entry.path(), kind));
        }
        listed.sort_by(|a, b| a.0.cmp(&b.0));
        let mut folders = Vec::new();
        for (path, kind) in listed {
            // Bản backup chỉ chứa file thường và thư mục. Symlink có thể trỏ ra ngoài (vd
            // một file hệ thống) và đưa nó vào kho lưu, nên từ chối.
            if kind.is_symlink() {
                return Err(format!(
                    "{} is a symbolic link; a backup made by `autoxide backup` has none",
                    path.display()
                ));
            }
            if kind.is_dir() {
                folders.push(path);
                continue;
            }
            let relative = path.strip_prefix(directory).map_err(|error| error.to_string())?;
            let key: Vec<String> = relative
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect();
            let key = key.join("/");
            let content = read_file(path).await.map_err(describe)?;
            storage.put(&key, content).await.map_err(describe)?;
            written.push(key);
            files += 1;
        }
        // Ngăn xếp: thư mục con xử lý theo thứ tự tên (đẩy ngược).
        pending.extend(folders.into_iter().rev());
    }
    Ok(files)
}

/// Lỗi kèm nguyên nhân gốc (lỗi nội bộ chỉ có câu chung chung).
pub(crate) fn describe(error: Error) -> String {
    match std::error::Error::source(&error) {
        Some(source) => format!("{}: {source}", error.code()),
        None => error.message(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autoxide_auth::api::{Accounts, NewAccount};
    use autoxide_kernel::tenancy::TenantContext;
    use autoxide_kernel::unstable::config::ConfigSource;
    use autoxide_testkit::TestDatabase;
    use futures_util::{StreamExt as _, TryStreamExt as _};
    use serde_json::Value;

    /// Thư mục tạm của một bài test, xoá khi xong.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("autoxide-backup-{}", uuid::Uuid::now_v7()));
            std::fs::create_dir_all(&path).unwrap();
            Scratch(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn settings(database_url: &str, files: &Path) -> Settings {
        let files = files.display().to_string();
        let source = ConfigSource::from_pairs([
            ("DATABASE_URL", database_url),
            ("AUTOXIDE_FILES_DIR", files.as_str()),
        ]);
        crate::settings::read(&source).unwrap()
    }

    /// Chạy từng câu SQL trên database `url` (sửa một bản backup cho bài test).
    async fn sql(url: &str, statements: &[&str]) {
        let connection = sea_orm::Database::connect(url).await.unwrap();
        let backend = sea_orm::ConnectionTrait::get_database_backend(&connection);
        for text in statements {
            let statement = autoxide_kernel::database::statement(backend, *text, []);
            sea_orm::ConnectionTrait::execute_raw(&connection, statement).await.unwrap();
        }
        connection.close().await.unwrap();
    }

    fn admin(email: &str) -> NewAccount {
        NewAccount::new(email, "Admin")
            .password(Some("correct horse battery staple".to_owned()))
            .admin(true)
    }

    /// Database có một quản trị viên và hai file.
    async fn seed(database_url: &str, files: &Path) {
        let settings = settings(database_url, files);
        autoxide_testkit::prepare_from_template(
            &settings.config.database,
            &settings.modules.migrator().unwrap(),
        )
        .await;
        let database = Database::connect(&settings.config.database).await.unwrap();
        settings.modules.migrator().unwrap().up(&database).await.unwrap();
        database.close().await.unwrap();
        let runtime = runtime::start(settings, Migrations::RequireApplied).await.unwrap();
        let accounts = runtime.modules.api::<dyn Accounts>().unwrap();
        accounts
            .create(&TenantContext::default_on(runtime.database.clone()), admin("root@example.com"))
            .await
            .unwrap();
        let storage = runtime.modules.api::<dyn Storage>().unwrap();
        for (key, text) in [("files/a", "first file"), ("files/b/c", "second file")] {
            let chunks = vec![Ok(bytes::Bytes::from(text))];
            storage.put(key, futures_util::stream::iter(chunks).boxed()).await.unwrap();
        }
        runtime.database.close().await.unwrap();
    }

    /// Dữ liệu đã về đủ: tài khoản có mặt (tạo lại thì trùng), file đúng nội dung.
    async fn check(database_url: &str, files: &Path) {
        let runtime = runtime::start(settings(database_url, files), Migrations::RequireApplied)
            .await
            .unwrap();
        let accounts = runtime.modules.api::<dyn Accounts>().unwrap();
        let duplicate = accounts
            .create(&TenantContext::default_on(runtime.database.clone()), admin("root@example.com"))
            .await
            .unwrap_err();
        assert_eq!(duplicate.code(), "auth.email_taken");
        let storage = runtime.modules.api::<dyn Storage>().unwrap();
        assert_eq!(storage.keys().await.unwrap(), ["files/a", "files/b/c"]);
        let file = storage.get("files/b/c").await.unwrap().unwrap();
        let chunks: Vec<bytes::Bytes> = file.content.try_collect().await.unwrap();
        assert_eq!(chunks.concat(), b"second file");
        runtime.database.close().await.unwrap();
    }

    /// Nguồn là database gate đang chọn; khôi phục vào một file SQLite mới.
    /// Thư mục backup chỉ chủ của nó mở được.
    #[cfg(unix)]
    #[test]
    fn thu_muc_backup_chi_chu_mo_duoc() {
        use std::os::unix::fs::PermissionsExt as _;
        let path = std::env::temp_dir().join(format!("autoxide-private-{}", uuid::Uuid::now_v7()));
        private_dir(&path.join("inner")).unwrap();
        let mode = std::fs::metadata(path.join("inner")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        std::fs::remove_dir_all(&path).unwrap();
    }

    /// Chế độ `multi` có placement riêng: không `--all` thì backup nói rõ database của placement không được chép;
    /// `--all` chép nó vào `placements/<tên>/` (manifest chính ghi sau cùng, nêu tên nó). Phục hồi sau sự cố: database của
    /// placement trống lại ở đúng URL, restore vào đúng tên. Bản backup không đúng database thì bị từ chối.
    #[tokio::test]
    async fn multi_backup_all_roi_restore_placement() {
        use autoxide_host::tenancy::NewPlacement;
        use autoxide_kernel::unstable::tenancy::{
            PlacementId, PlacementKind, TenancyConfig, TenancyMode,
        };
        TestDatabase::run(async |test| {
            let scratch = Scratch::new();
            let files = scratch.0.join("files");
            // `modules`: giá trị `AUTOXIDE_MODULES` (`all`: mọi module, như mặc định của test crate này; `official`:
            // `newsletter` tắt).
            let with_modules = |url: &str, modules: &str| {
                let files = files.display().to_string();
                let source = ConfigSource::from_pairs([
                    ("DATABASE_URL", url),
                    ("AUTOXIDE_FILES_DIR", files.as_str()),
                    ("AUTOXIDE_TENANCY_MODE", "multi"),
                    ("AUTOXIDE_SECRET_KEY", "a-configured-secret-that-is-long-enough-0123"),
                    ("AUTOXIDE_MODULES", modules),
                ]);
                crate::settings::read(&source).unwrap()
            };
            let multi = |url: &str| with_modules(url, "all");
            // Pool của chính test (database chính, sổ placement) cũng cỡ lệnh: bản này chạy song song với test khác
            // trên một Postgres bận (từng đỏ vì "pool timed out" khi Postgres hết chỗ).
            let settings = crate::commands::command_pools(multi(test.url()));
            let database = Database::connect(&settings.config.database).await.unwrap();
            let single = autoxide_host::tenancy::registry(
                database.clone(),
                settings.config.database.clone(),
                autoxide_kernel::unstable::tenancy::TenancyConfig::default(),
            );
            assert_eq!(skipped_placements(Some(&single)).await.unwrap(), "");
            let registry = autoxide_host::tenancy::registry(
                database.clone(),
                settings.config.database.clone(),
                TenancyConfig::with_mode(TenancyMode::Multi),
            );
            let placements =
                autoxide_host::tenancy::placements(&settings.modules, &registry).unwrap();
            placements.up_all().await.unwrap();
            for name in ["eu-1", "eu-2"] {
                let url = test.extra_database().await.unwrap();
                let new = NewPlacement::new(name, PlacementKind::Dedicated, url.parse().unwrap());
                placements.add(new).await.unwrap();
            }
            placements.up_all().await.unwrap();
            let warning = skipped_placements(Some(&registry)).await.unwrap();
            assert!(warning.contains("`autoxide backup --all`"), "{warning}");

            let backup = scratch.0.join("backup");
            let report = run_backup(multi(test.url()), backup.clone(), true).await.unwrap();
            assert!(report.contains("Backed up placement eu-1: "), "{report}");
            let read = |path: &std::path::Path| -> Value {
                serde_json::from_str(&std::fs::read_to_string(path.join(MANIFEST)).unwrap())
                    .unwrap()
            };
            let main = read(&backup);
            assert_eq!(main["placements"], serde_json::json!(["eu-1", "eu-2"]), "{main}");
            assert!(main["placement"].is_null(), "{main}");
            let eu1 = backup.join("placements/eu-1");
            let manifest = read(&eu1);
            assert_eq!(manifest["placement"]["name"], "eu-1", "{manifest}");
            assert!(!manifest["migrations"].as_array().unwrap().is_empty(), "{manifest}");

            // Database của eu-1 "mất": trống lại (mọi migration được gỡ), cùng URL.
            let id =
                placements.list().await.unwrap().into_iter().find(|p| p.name == "eu-1").unwrap().id;
            let eu1_database =
                registry.placement_database(PlacementId::from_uuid(id)).await.unwrap();
            let migrator = settings.modules.migrator().unwrap().keyed_on(&database);
            autoxide_host::migration::rollback(&migrator, &eu1_database, &|_, _| false)
                .await
                .unwrap();

            let restore = |directory: PathBuf, name: &str| {
                crate::commands::backup_placements::restore_placement(
                    multi(test.url()),
                    directory,
                    name.to_owned(),
                )
            };
            // Bản của eu-1 vào eu-2, bản chính vào một placement, bản của placement vào database chính: từ chối.
            let wrong = restore(eu1.clone(), "eu-2").await.unwrap_err();
            assert!(
                wrong.contains("the backup of placement `eu-1`, not of placement `eu-2`"),
                "{wrong}"
            );
            let wrong = run_restore(multi(test.url()), eu1.clone()).await.unwrap_err();
            assert!(wrong.contains("--placement eu-1"), "{wrong}");
            // Bản backup không chứa placement được hỏi: từ chối, nêu những placement nó có.
            let wrong = restore(backup.clone(), "eu-9").await.unwrap_err();
            assert!(
                wrong.contains("only these placements: eu-1, eu-2, not placement `eu-9`"),
                "{wrong}"
            );

            // Chép lỗi SAU khi đích đã được migrate (bản sao thiếu một bảng): đích được đưa về trống, placement giữ
            // `behind` — không bao giờ phục vụ lại một database dở.
            let broken = scratch.0.join("broken");
            std::fs::create_dir_all(&broken).unwrap();
            for file in [MANIFEST, "database.sqlite"] {
                std::fs::copy(eu1.join(file), broken.join(file)).unwrap();
            }
            let manifest = read(&broken);
            let first = manifest["tables"][0]["table"].as_str().unwrap().to_owned();
            let broken_url =
                format!("sqlite://{}?mode=rw", broken.join("database.sqlite").display());
            sql(&broken_url, &[format!("DROP TABLE {first}").as_str()]).await;
            let failed = restore(broken, "eu-1").await.unwrap_err();
            assert!(failed.contains("was emptied again"), "{failed}");
            let states = migrator.status(&eu1_database).await.unwrap();
            assert!(states.iter().all(|state| !state.applied), "eu-1 must be empty again");
            placements.check().await.unwrap();
            let state =
                placements.list().await.unwrap().into_iter().find(|p| p.name == "eu-1").unwrap();
            assert_eq!(state.schema_state, "behind");

            let eu2_id =
                placements.list().await.unwrap().into_iter().find(|p| p.name == "eu-2").unwrap().id;
            let eu2 = registry.placement_database(PlacementId::from_uuid(eu2_id)).await.unwrap();
            let backend = sea_orm::ConnectionTrait::get_database_backend(eu2.write());
            let run = async |text: &str| {
                let statement = autoxide_kernel::database::statement(backend, text, []);
                sea_orm::ConnectionTrait::execute_raw(eu2.write(), statement).await.unwrap();
            };

            // Thư mục của bản backup chính (`--all`) cũng được: lấy `placements/eu-1/` của nó. `newsletter` tắt mà bản
            // backup có bảng của nó (chế độ "nghỉ"): bảng đó cũng được restore.
            let restored = crate::commands::backup_placements::restore_placement(
                with_modules(test.url(), "official"),
                backup.clone(),
                "eu-1".to_owned(),
            )
            .await
            .unwrap();
            assert!(restored.starts_with("Restored placement eu-1:"), "{restored}");
            let official = with_modules(test.url(), "official");
            let dormant = official.modules.dormant_installed(&eu1_database).await.unwrap();
            assert!(dormant.contains(&"newsletter"), "{dormant:?}");
            let state =
                placements.list().await.unwrap().into_iter().find(|p| p.name == "eu-1").unwrap();
            assert_eq!(state.schema_state, "ready");
            // Placement đã có bảng: từ chối.
            let again = restore(eu1, "eu-1").await.unwrap_err();
            assert!(again.contains("already has Autoxide tables"), "{again}");

            // `--all` khi `newsletter` tắt mà các placement có bảng của nó: bản backup của từng placement mang theo bảng đó.
            let dormant_backup = scratch.0.join("dormant");
            run_backup(official, dormant_backup.clone(), true).await.unwrap();
            let manifest = read(&dormant_backup.join("placements/eu-2"));
            assert!(manifest.to_string().contains("\"newsletter_lists\""), "{manifest}");

            // Một placement lỗi giữa chừng (database của nó do bản mới hơn migrate): lỗi, nêu placement, và thư mục
            // không có `backup.json` chính — restore không nhận nó là bản backup.
            run("INSERT INTO auth_migrations (version, applied_at) VALUES ('m9999_future', 0)")
                .await;
            let partial = scratch.0.join("partial");
            let failed = run_backup(multi(test.url()), partial.clone(), true).await.unwrap_err();
            assert!(
                failed.contains("placement `eu-2`") && failed.contains("incomplete"),
                "{failed}"
            );
            assert!(!partial.join(MANIFEST).exists());
            let refused = run_restore(multi(test.url()), partial).await.unwrap_err();
            assert!(refused.contains("is not a backup made by `autoxide backup`"), "{refused}");
            autoxide_host::tenancy::close_placements(&registry).await;
            database.close().await.unwrap();
        })
        .await
        .unwrap();
    }

    /// Database đang ở bản cũ (thiếu migration mới nhất của `auth`): backup không đòi migrate trước, giữ đúng
    /// schema nguồn (`backup.json` ghi đúng danh sách đã áp), và restore bằng chương trình này vẫn được.
    #[tokio::test]
    async fn backup_database_chua_migrate_giu_schema_nguon() {
        TestDatabase::run(async |test| {
            let scratch = Scratch::new();
            let files_a = scratch.0.join("files-a");
            seed(test.url(), &files_a).await;
            let migrator = settings(test.url(), &files_a).modules.migrator().unwrap();
            let database =
                Database::connect(&settings(test.url(), &files_a).config.database).await.unwrap();
            let reverted = migrator.down(&database, "auth", 1).await.unwrap();
            let missing = format!("auth/{}", reverted[0].name);
            database.close().await.unwrap();

            let backup = scratch.0.join("backup");
            let report =
                run_backup(settings(test.url(), &files_a), backup.clone(), false).await.unwrap();
            assert!(report.contains("1 migration(s) behind this program"), "{report}");
            let manifest: Value =
                serde_json::from_str(&std::fs::read_to_string(backup.join(MANIFEST)).unwrap())
                    .unwrap();
            let listed: Vec<&str> = manifest["migrations"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(Value::as_str)
                .collect();
            assert!(!listed.contains(&missing.as_str()), "{missing} must not be in the backup");
            assert_eq!(listed.len(), migrator.names().len() - 1);

            let restored =
                format!("sqlite://{}?mode=rwc", scratch.0.join("restored.sqlite").display());
            let files_b = scratch.0.join("files-b");
            run_restore(settings(&restored, &files_b), backup.clone()).await.unwrap();
            check(&restored, &files_b).await;

            // Bản cài này tắt `newsletter` mà bản backup có bảng của nó (chế độ "nghỉ"): restore mang theo bảng đó,
            // kể cả khi nguồn đi sau chương trình một migration.
            let official = scratch.0.join("official.sqlite");
            let official_url = format!("sqlite://{}?mode=rwc", official.display());
            let files_c = scratch.0.join("files-c").display().to_string();
            let source = ConfigSource::from_pairs([
                ("DATABASE_URL", official_url.as_str()),
                ("AUTOXIDE_FILES_DIR", files_c.as_str()),
                ("AUTOXIDE_MODULES", "official"),
            ]);
            let official_settings = crate::settings::read(&source).unwrap();
            let modules = official_settings.modules.migrator().unwrap();
            let dormant_modules = crate::settings::read(&source).unwrap().modules;
            run_restore(official_settings, backup.clone()).await.unwrap();
            let target = Database::connect(&settings(&official_url, &files_b).config.database)
                .await
                .unwrap();
            let installed = dormant_modules.dormant_installed(&target).await.unwrap();
            assert!(installed.contains(&"newsletter"), "{installed:?}");
            assert!(modules.pending(&target).await.unwrap().is_empty());
            target.close().await.unwrap();

            // Database do một bản Autoxide MỚI hơn migrate (có migration chương trình này không biết): báo rõ.
            let database =
                Database::connect(&settings(test.url(), &files_a).config.database).await.unwrap();
            let backend = sea_orm::ConnectionTrait::get_database_backend(database.write());
            let future = autoxide_kernel::database::statement(
                backend,
                "INSERT INTO auth_migrations (version, applied_at) VALUES ($1, $2)",
                ["m9999_from_the_future".into(), 0i64.into()],
            );
            sea_orm::ConnectionTrait::execute_raw(database.write(), future).await.unwrap();
            database.close().await.unwrap();
            let newer = run_backup(settings(test.url(), &files_a), scratch.0.join("newer"), false)
                .await
                .unwrap_err();
            assert!(newer.contains("migrated by a newer Autoxide"), "{newer}");

            // Restore một bản backup do bản mới hơn làm: từ chối trước khi chạm database đích.
            let mut manifest: Value =
                serde_json::from_str(&std::fs::read_to_string(backup.join(MANIFEST)).unwrap())
                    .unwrap();
            manifest["migrations"]
                .as_array_mut()
                .unwrap()
                .push(Value::from("auth/m9999_from_the_future"));
            std::fs::write(backup.join(MANIFEST), manifest.to_string()).unwrap();
            let empty = format!("sqlite://{}?mode=rwc", scratch.0.join("empty.sqlite").display());
            let refused =
                run_restore(settings(&empty, &files_b), backup.clone()).await.unwrap_err();
            assert!(refused.contains("1 migration(s) this Autoxide"), "{refused}");
            assert!(refused.contains("auth/m9999_from_the_future"), "{refused}");

            // Module không có trong bản này: không có dòng nào thì bỏ qua được, có dữ liệu thì từ chối, nêu tên.
            manifest["migrations"].as_array_mut().unwrap().pop();
            manifest["migrations"].as_array_mut().unwrap().push(Value::from("unknown/m0001_x"));
            let tables = manifest["tables"].as_array_mut().unwrap();
            tables.push(serde_json::json!({"table": "unknown_things", "rows": 0}));
            let checked = super::super::backup_checks::open_checked(
                &settings(&empty, &files_b).modules,
                &migrator,
                &manifest,
                &backup,
                &scratch.0,
            )
            .await
            .unwrap();
            checked.0.close().await.unwrap();
            let last = manifest["tables"].as_array().unwrap().len() - 1;
            manifest["tables"][last]["rows"] = Value::from(3);
            std::fs::write(backup.join(MANIFEST), manifest.to_string()).unwrap();
            let refused =
                run_restore(settings(&empty, &files_b), backup.clone()).await.unwrap_err();
            assert!(refused.contains("modules this Autoxide does not have (unknown)"), "{refused}");
            let target =
                Database::connect(&settings(&empty, &files_b).config.database).await.unwrap();
            let states = migrator.status(&target).await.unwrap();
            assert!(states.iter().all(|state| !state.applied), "the target must stay untouched");
            target.close().await.unwrap();

            // Nguồn không có bảng nào của Autoxide (vd `DATABASE_URL` sai): không có bản backup "0 dòng".
            let nothing = run_backup(settings(&empty, &files_b), scratch.0.join("nothing"), false)
                .await
                .unwrap_err();
            assert!(nothing.contains("no Autoxide tables"), "{nothing}");
        })
        .await
        .unwrap();
    }

    #[test]
    fn canh_bao_chi_khi_trong_container_va_cung_thiet_bi_voi_goc() {
        let dir = Path::new("/data/b");
        assert!(warn_unmounted(true, true, dir).is_some_and(|text| text.contains("/data/b")));
        assert!(warn_unmounted(true, false, dir).is_none());
        assert!(warn_unmounted(false, true, dir).is_none());
    }

    #[test]
    fn loi_quyen_ghi_noi_cach_sua() {
        let error = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        let text = describe_io(Path::new("/backups"), &error);
        assert!(text.contains("permission denied") && text.contains("chown 10001"), "{text}");
        assert!(!text.contains("os error"));
    }

    #[test]
    fn duong_dan_bao_cao_la_tuyet_doi() {
        assert!(absolute(Path::new("backups/x")).is_absolute());
    }

    #[tokio::test]
    async fn backup_roi_restore_vao_sqlite() {
        TestDatabase::run(async |test| {
            let scratch = Scratch::new();
            seed(test.url(), &scratch.0.join("files-a")).await;
            let backup = scratch.0.join("backup");

            let report =
                run_backup(settings(test.url(), &scratch.0.join("files-a")), backup.clone(), false)
                    .await
                    .unwrap();
            assert!(report.starts_with("Backed up "), "{report}");
            assert!(report.contains(" and 2 files"), "{report}");

            let restored =
                format!("sqlite://{}?mode=rwc", scratch.0.join("restored.sqlite").display());
            let files = scratch.0.join("files-b");
            let report = run_restore(settings(&restored, &files), backup.clone()).await.unwrap();
            assert!(report.starts_with("Restored "), "{report}");
            check(&restored, &files).await;

            // Database đích đã có dữ liệu, hay thư mục backup đã có gì: từ chối.
            let again = run_restore(settings(&restored, &files), backup.clone()).await.unwrap_err();
            assert!(again.contains("restore into a new, empty database"), "{again}");
            let full = run_backup(settings(test.url(), &scratch.0.join("files-a")), backup, false)
                .await
                .unwrap_err();
            assert!(full.contains("is not empty"), "{full}");
        })
        .await
        .unwrap();
    }

    /// Nguồn là một file SQLite; khôi phục vào database gate đang chọn (lượt Postgres
    /// của gate: SQLite → Postgres).
    #[tokio::test]
    async fn backup_tu_sqlite_restore_vao_database_cua_gate() {
        TestDatabase::run(async |test| {
            let scratch = Scratch::new();
            let source = format!("sqlite://{}?mode=rwc", scratch.0.join("source.sqlite").display());
            seed(&source, &scratch.0.join("files-a")).await;
            let backup = scratch.0.join("backup");
            run_backup(settings(&source, &scratch.0.join("files-a")), backup.clone(), false)
                .await
                .unwrap();

            let files = scratch.0.join("files-b");
            run_restore(settings(test.url(), &files), backup.clone()).await.unwrap();

            check(test.url(), &files).await;
            // Bản backup bị cài symlink trỏ ra ngoài: từ chối, không đọc file đó.
            let tampered = scratch.0.join("tampered");
            std::fs::create_dir_all(&tampered).unwrap();
            for entry in ["backup.json", "database.sqlite"] {
                std::fs::copy(backup.join(entry), tampered.join(entry)).unwrap();
            }
            std::fs::create_dir_all(tampered.join("files/files")).unwrap();
            std::os::unix::fs::symlink("/etc/hostname", tampered.join("files/files/x")).unwrap();
            let target = format!("sqlite://{}?mode=rwc", scratch.0.join("t.sqlite").display());
            let refused =
                run_restore(settings(&target, &scratch.0.join("files-c")), tampered).await;
            assert!(refused.unwrap_err().contains("is a symbolic link"));
            // Chính thư mục `files` là symlink (trỏ ra ngoài bản backup), hay `database.sqlite` là symlink: từ chối
            // (rà core K4 — trước đây chỉ các mục bên trong `files/` được kiểm).
            let outside = scratch.0.join("outside");
            std::fs::create_dir_all(outside.join("files")).unwrap();
            std::fs::write(outside.join("files/x"), "x").unwrap();
            for linked in ["files", "database.sqlite"] {
                let tampered = scratch.0.join(format!("tampered-{linked}"));
                std::fs::create_dir_all(&tampered).unwrap();
                std::fs::copy(backup.join("backup.json"), tampered.join("backup.json")).unwrap();
                if linked == "files" {
                    std::fs::copy(backup.join("database.sqlite"), tampered.join("database.sqlite"))
                        .unwrap();
                    std::os::unix::fs::symlink(&outside, tampered.join("files")).unwrap();
                } else {
                    std::os::unix::fs::symlink(
                        backup.join("database.sqlite"),
                        tampered.join("database.sqlite"),
                    )
                    .unwrap();
                }
                let target = format!(
                    "sqlite://{}?mode=rwc",
                    scratch.0.join(format!("t-{linked}.sqlite")).display()
                );
                let refused =
                    run_restore(settings(&target, &scratch.0.join("files-d")), tampered).await;
                let error = refused.unwrap_err();
                assert!(error.contains("is a symbolic link"), "{linked}: {error}");
            }
            // Thư mục không phải bản backup: báo rõ.
            let wrong = run_restore(settings(test.url(), &files), scratch.0.clone()).await;
            assert!(wrong.unwrap_err().contains("is not a backup made by `autoxide backup`"));
        })
        .await
        .unwrap();
    }

    /// Chép cả cây thư mục `from` vào `to`.
    fn copy_tree(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_tree(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    /// Restore hỏng SAU khi database đích đã được migrate (bản sao thiếu một bảng): đích được đưa về trống, nên chạy
    /// lại với bản backup lành là được — không kẹt ở "already has Autoxide tables" (rà core K4).
    #[tokio::test]
    async fn restore_hong_giua_chung_dua_dich_ve_trong_chay_lai_duoc() {
        TestDatabase::run(async |test| {
            let scratch = Scratch::new();
            let source = format!("sqlite://{}?mode=rwc", scratch.0.join("source.sqlite").display());
            seed(&source, &scratch.0.join("files-a")).await;
            let backup = scratch.0.join("backup");
            run_backup(settings(&source, &scratch.0.join("files-a")), backup.clone(), false)
                .await
                .unwrap();

            let broken = scratch.0.join("broken");
            std::fs::create_dir_all(&broken).unwrap();
            for file in [MANIFEST, "database.sqlite"] {
                std::fs::copy(backup.join(file), broken.join(file)).unwrap();
            }
            // Đủ file của bản backup: chỉ database hỏng (thiếu bảng), mọi kiểm trước khi chạm đích đều qua.
            copy_tree(&backup.join(FILES_DIR), &broken.join(FILES_DIR));
            let manifest: Value =
                serde_json::from_str(&std::fs::read_to_string(broken.join(MANIFEST)).unwrap())
                    .unwrap();
            let first = manifest["tables"][0]["table"].as_str().unwrap().to_owned();
            let broken_url =
                format!("sqlite://{}?mode=rw", broken.join("database.sqlite").display());
            sql(&broken_url, &[format!("DROP TABLE {first}").as_str()]).await;

            let files = scratch.0.join("files-b");
            let failed = run_restore(settings(test.url(), &files), broken).await.unwrap_err();
            assert!(failed.contains("was emptied again"), "{failed}");
            let target_settings = settings(test.url(), &files);
            let target = Database::connect(&target_settings.config.database).await.unwrap();
            let states = target_settings.modules.migrator().unwrap().status(&target).await.unwrap();
            target.close().await.unwrap();
            assert!(states.iter().all(|state| !state.applied), "the target must be empty again");

            run_restore(settings(test.url(), &files), backup).await.unwrap();
            check(test.url(), &files).await;
        })
        .await
        .unwrap();
    }

    /// Bản backup hỏng mà vẫn đủ số file: tên file kho không nhận, file bị cắt ngắn (tổng byte lệch `file_bytes`) —
    /// từ chối khi đích còn nguyên; database chép thiếu dòng (lệch `rows` của manifest) — báo lỗi, đích về trống. Không
    /// bao giờ báo "Restored" với dữ liệu hỏng (rà core K4 vòng 2).
    #[tokio::test]
    async fn ban_backup_hong_bi_tu_choi_khong_bao_restored() {
        TestDatabase::run(async |test| {
            let scratch = Scratch::new();
            let source = format!("sqlite://{}?mode=rwc", scratch.0.join("source.sqlite").display());
            seed(&source, &scratch.0.join("files-a")).await;
            let backup = scratch.0.join("backup");
            run_backup(settings(&source, &scratch.0.join("files-a")), backup.clone(), false)
                .await
                .unwrap();
            let copy_of = |name: &str| {
                let copy = scratch.0.join(name);
                for file in [MANIFEST, "database.sqlite"] {
                    std::fs::create_dir_all(&copy).unwrap();
                    std::fs::copy(backup.join(file), copy.join(file)).unwrap();
                }
                copy_tree(&backup.join(FILES_DIR), &copy.join(FILES_DIR));
                copy
            };
            let target_is_empty = async || {
                let target = settings(test.url(), &scratch.0.join("files-t"));
                let database = Database::connect(&target.config.database).await.unwrap();
                let states = target.modules.migrator().unwrap().status(&database).await.unwrap();
                database.close().await.unwrap();
                states.iter().all(|state| !state.applied)
            };
            let restore = async |directory: PathBuf| {
                run_restore(settings(test.url(), &scratch.0.join("files-t")), directory)
                    .await
                    .unwrap_err()
            };

            // Tên file mà kho không nhận làm khoá (cùng số file: thay tên một file).
            let renamed = copy_of("renamed");
            std::fs::rename(renamed.join("files/files/a"), renamed.join("files/files/a b"))
                .unwrap();
            let refused = restore(renamed).await;
            assert!(refused.contains("has no file or directory with that name"), "{refused}");
            assert!(target_is_empty().await, "refused before touching the target");

            // File bị cắt ngắn: cùng số file, khác tổng byte.
            let cut = copy_of("cut");
            std::fs::write(cut.join("files/files/a"), "f").unwrap();
            let refused = restore(cut).await;
            assert!(refused.contains("bytes of files"), "{refused}");
            assert!(target_is_empty().await, "refused before touching the target");

            // Database thiếu dòng: xoá một dòng của bảng có dữ liệu.
            let short = copy_of("short");
            let manifest: Value =
                serde_json::from_str(&std::fs::read_to_string(short.join(MANIFEST)).unwrap())
                    .unwrap();
            let table = manifest["tables"]
                .as_array()
                .unwrap()
                .iter()
                // Không phải bảng khoá gốc: thiếu khoá gốc thì không gỡ được migration có khoá (`audit`) để đưa đích về
                // trống — tình huống khác, không phải điều bài này thử.
                .find(|table| {
                    table["rows"].as_u64().unwrap_or_default() > 0
                        && table["table"] != "kernel_secrets"
                })
                .unwrap()["table"]
                .as_str()
                .unwrap()
                .to_owned();
            let short_url = format!("sqlite://{}?mode=rw", short.join("database.sqlite").display());
            sql(
                &short_url,
                &[format!("DELETE FROM {table} WHERE rowid = (SELECT MIN(rowid) FROM {table})")
                    .as_str()],
            )
            .await;
            let failed = restore(short).await;
            assert!(failed.contains(&format!("rows in `{table}`")), "{failed}");
            assert!(failed.contains("was emptied again"), "{failed}");
            assert!(target_is_empty().await, "the target is empty again");
        })
        .await
        .unwrap();
    }

    /// Đưa file vào kho hỏng giữa chừng (file thứ hai không ghi được): file lượt này đã đưa vào bị xoá lại, database
    /// về trống — không để file mồ côi trong kho (rà core K4 vòng 2).
    #[tokio::test]
    async fn dua_file_hong_giua_chung_khong_de_file_mo_coi() {
        TestDatabase::run(async |test| {
            let scratch = Scratch::new();
            let source = format!("sqlite://{}?mode=rwc", scratch.0.join("source.sqlite").display());
            seed(&source, &scratch.0.join("files-a")).await;
            let backup = scratch.0.join("backup");
            run_backup(settings(&source, &scratch.0.join("files-a")), backup.clone(), false)
                .await
                .unwrap();
            // Kho đích: `files/b` là một file thường, nên `files/b/c` (đưa sau `files/a`) không ghi được.
            let files = scratch.0.join("files-b");
            std::fs::create_dir_all(files.join("files")).unwrap();
            std::fs::write(files.join("files/b"), "in the way").unwrap();
            let failed = run_restore(settings(test.url(), &files), backup).await.unwrap_err();
            assert!(failed.contains("was emptied again"), "{failed}");
            assert!(
                !files.join("files/a").exists(),
                "the file put before the failure is removed again"
            );
        })
        .await
        .unwrap();
    }

    /// Backup rồi restore mang theo cả thông tin (bảng `media_…`) lẫn nội dung (khoá
    /// `media/…`) của thư viện media.
    #[tokio::test]
    async fn backup_mang_theo_media() {
        use autoxide_media::api::{Media, MediaVisibility};

        TestDatabase::run(async |test| {
            let scratch = Scratch::new();
            let files_a = scratch.0.join("files-a");
            let storage = [("AUTOXIDE_FILES_DIR", files_a.display().to_string())];
            let runtime = crate::e2e::media::start(test.url(), &storage).await;
            let token = crate::e2e::media::admin_token(&runtime, "root@example.com").await;
            let auth = format!("Bearer {token}");
            let png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR\x00\x00\x00\x07\x00\x00\x00\x05\x08\x06\x00\x00\x00\x00\x00\x00\x00";
            let headers = [("authorization", auth.as_str()), ("content-type", "image/png")];
            let (_, _, uploaded) =
                crate::e2e::media::call(&runtime, "POST", "/api/v1/media?name=a.png", &headers, png.to_vec())
                    .await;
            let id: uuid::Uuid = uploaded["data"]["id"].as_str().unwrap().parse().unwrap();
            let headers = [
                ("authorization", auth.as_str()),
                ("content-type", "application/json"),
                ("if-match", "*"),
            ];
            let change = br#"{"alt": "Seven by five", "visibility": "public"}"#.to_vec();
            let (status, _, _) =
                crate::e2e::media::call(&runtime, "PATCH", &format!("/api/v1/media/{id}"), &headers, change)
                    .await;
            assert_eq!(status, axum::http::StatusCode::OK);
            runtime.database.close().await.unwrap();

            let backup = scratch.0.join("backup");
            run_backup(settings(test.url(), &files_a), backup.clone(), false).await.unwrap();
            let restored =
                format!("sqlite://{}?mode=rwc", scratch.0.join("restored.sqlite").display());
            let files_b = scratch.0.join("files-b");
            run_restore(settings(&restored, &files_b), backup).await.unwrap();

            let runtime = runtime::start(settings(&restored, &files_b), Migrations::RequireApplied)
                .await
                .unwrap();
            let media = runtime.modules.api::<dyn Media>().unwrap();
            let item = media.find(&TenantContext::default_on(runtime.database.clone()), id).await.unwrap().unwrap();
            assert_eq!((item.width, item.height, item.alt.as_str()), (Some(7), Some(5), "Seven by five"));
            assert_eq!(item.visibility, MediaVisibility::Public);
            let storage = runtime.modules.api::<dyn Storage>().unwrap();
            let keys = storage.keys_with_prefix("media/").await.unwrap();
            assert_eq!(keys.len(), 1);
            assert!(item.url.ends_with(keys[0].rsplit('/').next().unwrap()));
            let file = storage.get(&keys[0]).await.unwrap().unwrap();
            let chunks: Vec<bytes::Bytes> = file.content.try_collect().await.unwrap();
            assert_eq!(chunks.concat(), png);
            runtime.database.close().await.unwrap();
        })
        .await
        .unwrap();
    }
}
