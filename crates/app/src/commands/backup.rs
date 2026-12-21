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
use autoxide_host::backup::{self, FILES_DIR, MANIFEST, new_private_dir, private_dir};

use super::backup_checks::{listed, open_checked, placements_to_restore, verify};
use autoxide_host::backup::DATABASE_FILE;

// `args_conflicts_with_subcommands`: `autoxide backup <thư mục>` tạo bản backup, `autoxide backup verify <thư mục>` kiểm
// một bản có sẵn; hai cách gọi không trộn tham số của nhau.
#[derive(Debug, Clone, clap::Args)]
#[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
pub struct BackupArguments {
    #[command(subcommand)]
    action: Option<BackupAction>,
    /// Directory to write the backup into; created when missing, must be empty. A directory named `verify` is
    /// written as `./verify`.
    #[arg(required = true)]
    directory: Option<PathBuf>,
    /// Also back up every tenant database (placement), and its own file storage, into
    /// `placements/<name>/` of the directory (multi-tenant mode).
    #[arg(long)]
    all: bool,
    /// Back up even when the database has tables that hold rows but belong to no module of this program (a
    /// module removed from the binary, a table made by hand): they are left out of the backup and listed in
    /// `backup.json`. Without it such tables stop the backup.
    #[arg(long)]
    leave_out_unowned: bool,
}

#[derive(Debug, Clone, clap::Subcommand)]
enum BackupAction {
    /// Check a backup without restoring it: every file is there, `files/` holds nothing else, and each file matches
    /// the SHA-256 recorded in its `backup.json` (with `--all`, the placements inside too).
    ///
    /// Needs no database and no configuration. Exits with status 1 and names the first damaged or missing file
    /// when the backup is not intact. `restore` runs the same check before it touches the database.
    Verify {
        /// Directory made by `backup` (or one placement's `placements/<name>/` inside it).
        directory: PathBuf,
    },
}

#[derive(Debug, Clone, clap::Args)]
pub struct RestoreArguments {
    /// Directory made by `backup` (for `--placement`: one made with `--all`, or its
    /// `placements/<name>/`).
    directory: PathBuf,
    /// Restore the backup of this tenant database (placement) into that same placement, whose database
    /// must be empty again, instead of the main database; the files go to its own file storage, or the
    /// shared one.
    #[arg(long)]
    placement: Option<String>,
}

pub fn backup(arguments: &BackupArguments) -> ExitCode {
    if let Some(BackupAction::Verify { directory }) = &arguments.action {
        // Không đọc cấu hình, không mở database: kiểm được bản backup trên một máy chỉ có binary.
        return finish(verify_runtime(directory.clone()));
    }
    let Some(directory) = arguments.directory.clone() else {
        return report_failure("give the directory to write the backup into");
    };
    let settings = match settings::load() {
        Ok(settings) => settings,
        Err(errors) => return report_invalid_configuration(&errors),
    };
    let config = settings.config.clone();
    let unowned = if arguments.leave_out_unowned {
        backup::UnownedTables::LeaveOut
    } else {
        backup::UnownedTables::Refuse
    };
    let settings = super::command_pools(settings);
    finish(run_with_observability(
        &config,
        run_backup_of(settings, directory, arguments.all, None, unowned),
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

fn verify_runtime(directory: PathBuf) -> Result<String, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?
        .block_on(run_verify(directory))
}

/// Kiểm bản backup trong `directory` (và mọi placement nó chứa, khi làm bằng `--all`) bằng đúng hàm restore dùng; trả
/// nội dung in ra.
pub(crate) async fn run_verify(directory: PathBuf) -> Result<String, String> {
    let directory = absolute(&directory);
    let mut text = String::new();
    let mut pending = vec![(directory.clone(), "the backup".to_owned())];
    while let Some((folder, what)) = pending.pop() {
        let manifest = read_manifest(&folder).await?;
        let verified = verify(&folder, &manifest)
            .await
            .map_err(|error| format!("{what} ({}): {error}", folder.display()))?;
        for name in listed(&manifest, "placements") {
            let inner = super::backup_placements::placement_directory(&folder, name)?;
            pending.push((inner, format!("placement `{name}`")));
        }
        let files = manifest["files"].as_u64().unwrap_or_default();
        text.push_str(&match verified.hashed {
            0 => format!(
                "{} ({}): {files} files found as listed. This backup records no checksums (made by Autoxide {}), \
                 so their content was not checked.\n",
                capitalized(&what),
                folder.display(),
                super::backup_checks::shown(manifest["autoxide"].as_str().unwrap_or("(unknown version)")),
            ),
            hashed => format!(
                "{} ({}) is intact: {hashed} files match their SHA-256 ({files} stored files and {DATABASE_FILE}).\n",
                capitalized(&what),
                folder.display(),
            ),
        });
        text.push_str(&left_out_note(&manifest));
    }
    Ok(text)
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

/// Tạo bản backup trong `directory`; trả nội dung in ra. Lõi nằm ở `autoxide_host::backup`, dùng
/// chung với job backup theo lịch. Bảng có dữ liệu mà không thuộc module nào thì dừng (như lệnh không có
/// `--leave-out-unowned`). Chỉ test dùng: lệnh gọi [`run_backup_of`] với lựa chọn của người chạy.
#[cfg(test)]
pub(crate) async fn run_backup(
    settings: Settings,
    directory: PathBuf,
    all: bool,
) -> Result<String, String> {
    run_backup_of(
        super::command_pools(settings),
        directory,
        all,
        None,
        backup::UnownedTables::Refuse,
    )
    .await
}

/// Như [`run_backup`]; `only` (với `all`): chỉ sao lưu các placement có tên trong đó — `autoxide upgrade` bỏ qua
/// placement không còn migration chờ. Database chính luôn được sao lưu. `unowned`: làm gì với bảng có dữ liệu mà
/// không module nào của chương trình này sở hữu.
pub(crate) async fn run_backup_of(
    settings: Settings,
    directory: PathBuf,
    all: bool,
    only: Option<&std::collections::BTreeSet<String>>,
    unowned: backup::UnownedTables,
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
            super::backup_placements::write_all(&runtime, &names, &directory, only, unowned).await.map_err(|error| {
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
            backup::BackupOf::main(placements).with_unowned(unowned),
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
        text.push_str(&left_out_warning(&manifest, "the database"));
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

/// Cảnh báo in ra khi bản backup của `what` bỏ lại bảng không thuộc module nào (`--leave-out-unowned`); rỗng khi
/// không bỏ bảng nào.
pub(crate) fn left_out_warning(manifest: &backup::BackupManifest, what: &str) -> String {
    if manifest.left_out.is_empty() {
        return String::new();
    }
    let listed: Vec<String> = manifest
        .left_out
        .iter()
        .map(|table| format!("{} ({} rows)", table.table, table.rows))
        .collect();
    format!(
        "WARNING: {what} has tables that belong to no module of this program; they are NOT in the backup: {}.\n",
        listed.join(", ")
    )
}

/// Bảng có dữ liệu ở `database` mà không module nào của chương trình sở hữu (cả module đang tắt mà database có bảng):
/// một câu kể tên chúng, `None` khi không có. Bản backup của database đó sẽ dừng vì chúng (trừ khi
/// `--leave-out-unowned`); `doctor` và `upgrade --dry-run` báo trước.
pub(crate) async fn unowned_problem(
    modules: &autoxide_kernel::unstable::module::Modules,
    database: &Database,
) -> Result<Option<String>, String> {
    let names = modules.names();
    let (_, owners) = with_dormant(modules, database, &names).await?;
    let unowned = autoxide_host::transfer::unowned_tables(database, &owners)
        .await
        .map_err(|error| error.to_string())?;
    if unowned.is_empty() {
        return Ok(None);
    }
    let listed: Vec<String> =
        unowned.iter().map(|table| format!("{} ({} rows)", table.table, table.rows)).collect();
    Ok(Some(format!(
        "the database has tables that hold rows but belong to no module of this program, so a backup cannot \
         hold them: {}",
        listed.join(", ")
    )))
}

/// Nhắc khi restore một bản backup đã bỏ lại bảng không thuộc module nào (`backup.json` có `left_out`): dữ liệu đó
/// không có trong database vừa restore.
pub(crate) fn left_out_note(manifest: &serde_json::Value) -> String {
    let Some(left_out) = manifest["left_out"].as_array().filter(|tables| !tables.is_empty()) else {
        return String::new();
    };
    let listed: Vec<&str> = left_out.iter().filter_map(|table| table["table"].as_str()).collect();
    format!(
        "Note: this backup was made with `--leave-out-unowned` and does not hold these tables: {}.\n",
        listed.join(", ")
    )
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
/// được chép. Trả lời cảnh báo để in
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
         {}. Run `{program} backup --all` to back them up too, with their own file storage.\n",
        others.join(", "),
        program = autoxide_kernel::program::name()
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
             `{program} restore <directory> --placement {name}`",
            program = autoxide_kernel::program::name()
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
        let (source, dormant, inventory) =
            open_checked(&settings.modules, &migrator, &manifest, &directory, &scratch).await?;
        // Giữ lock migration của đích suốt lượt: một máy chủ khởi động trên database đó (hay một lệnh restore khác)
        // không migrate nó xen giữa lúc migrate và lúc chép.
        let restored = match MigrationLock::acquire(&settings.config.database, LOCK_WAIT).await {
            Ok(lock) => {
                let restored =
                    restore_checked(settings, &dormant, &source, &directory, &inventory).await;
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
        text.push_str(&left_out_note(&manifest));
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
    inventory: &super::backup_checks::Inventory,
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
        Ok(_) => fill(settings, dormant, source, directory, inventory).await,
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
    inventory: &super::backup_checks::Inventory,
) -> Result<(Vec<CopiedTable>, u64), String> {
    let runtime = runtime::start(settings, Migrations::RequireApplied).await?;
    let restored = async {
        let mut names = runtime.modules.names();
        names.extend(dormant.iter().copied());
        let tables = copy_modules(source, &runtime.database, &names)
            .await
            .map_err(|error| error.to_string())?;
        let files = match file_store(&runtime) {
            Some(storage) => {
                load_all_or_none(storage, &directory.join(FILES_DIR), inventory).await?
            }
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

/// Đưa mọi file của `directory` (thư mục `files/` của bản backup) vào nơi lưu, theo thứ tự tên; trả số file. Chỉ đưa
/// đúng các file đã kiểm (`inventory`): file mở ra phải là file lúc kiểm (cùng thiết bị, inode, cỡ) — tráo file hay
/// thư mục giữa lúc kiểm và lúc đọc (symlink ra ngoài) thì từ chối. Hỏng giữa chừng: xoá các file lượt này đã thêm vào
/// kho (khoá đã có sẵn trước đó thì không đụng), rồi báo lỗi.
pub(crate) async fn load_all_or_none(
    storage: Arc<dyn Storage>,
    directory: &Path,
    inventory: &super::backup_checks::Inventory,
) -> Result<u64, String> {
    let mut added = Vec::new();
    match load_files(&storage, directory, inventory, &mut added).await {
        Ok(files) => Ok(files),
        Err(error) => {
            for key in &added {
                if let Err(undo) = storage.delete(key).await {
                    tracing::warn!(key = %key, error = %undo, "cannot remove a file of a failed restore");
                }
            }
            Err(error)
        }
    }
}

/// Đưa file của `inventory` vào nơi lưu theo thứ tự đường dẫn; ghi vào `added` khoá chưa có trong kho trước đó.
async fn load_files(
    storage: &Arc<dyn Storage>,
    directory: &Path,
    inventory: &super::backup_checks::Inventory,
    added: &mut Vec<String>,
) -> Result<u64, String> {
    let mut files = 0;
    for (relative, expected) in inventory {
        let path = directory.join(relative);
        // Mở không chặn và loại file không thường ngay lúc mở (FIFO bị tráo vào sau lúc kiểm không làm treo restore).
        let file = tokio::fs::File::from_std(super::backup_checks::open_regular(&path)?);
        // `fstat` trên chính file đã mở, so với lúc kiểm: không đọc theo đường dẫn lần nữa.
        let metadata =
            file.metadata().await.map_err(|error| format!("{}: {error}", path.display()))?;
        if !metadata.is_file() || super::backup_checks::FileIdentity::of(&metadata) != *expected {
            return Err(format!(
                "{} changed while the restore was running; restore from a copy no one else writes to",
                path.display()
            ));
        }
        let key: Vec<String> = relative
            .components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect();
        let key = key.join("/");
        let existed = storage.head(&key).await.map_err(describe)?.is_some();
        storage.put(&key, stream_of(file)).await.map_err(describe)?;
        if !existed {
            added.push(key);
        }
        files += 1;
    }
    Ok(files)
}

/// Nội dung của file đã mở, đọc dần từng khúc 64 KiB.
fn stream_of(file: tokio::fs::File) -> autoxide_kernel::unstable::storage::ByteStream {
    use futures_util::StreamExt as _;
    use tokio::io::AsyncReadExt as _;
    futures_util::stream::unfold(Some(file), |file| async move {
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
    })
    .boxed()
}

/// Lỗi kèm nguyên nhân gốc (lỗi nội bộ chỉ có câu chung chung).
pub(crate) fn describe(error: Error) -> String {
    match std::error::Error::source(&error) {
        Some(source) => format!("{}: {source}", error.code()),
        None => error.message(),
    }
}

#[cfg(test)]
mod tests;
