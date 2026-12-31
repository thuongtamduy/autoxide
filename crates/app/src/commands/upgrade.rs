//! Lệnh `autoxide upgrade`: nâng database lên bản của binary này trong một lệnh.
//!
//! 1. Giữ khoá migration (như `migrate up`), đọc trạng thái database. Database mới hơn binary: từ chối
//!    (`kernel.database_newer`).
//! 2. Đoán bản đang cài từ bảng phát hành nhúng (`releases.rs`), kiểm bảng tương thích (`compatibility.rs`): bản quá
//!    cũ hay còn bước tay chưa `--confirm` thì từ chối, không đổi gì.
//! 3. Đếm migration chờ, hỏi chúng có từ chối database này không (`Migration::refuse`); `--dry-run` dừng ở đây. Không có gì chờ: xong.
//! 4. Sao lưu database kèm kho file (`autoxide backup`) — BÊN TRONG lệnh, trước migration đầu tiên. Không sao lưu được
//!    thì dừng, trừ khi có `--no-backup`. `--backup recent`: không sao lưu mà đòi bản sao lưu định kỳ đủ mới. Cài mới
//!    (chưa có migration nào) thì không có gì để sao lưu.
//! 5. Kiểm khoá còn giữ, rồi migrate. Hỏng giữa chừng thì chạy lại làm tiếp phần còn lại.
//! 6. Thả khoá, chạy lại các bước kiểm của `doctor`, in báo cáo (chữ hay `--json`) kèm đường quay về.
//!
//! Mã thoát: 0 xong (hay không có gì làm), 1 hỏng hay bị từ chối, 2 cấu hình sai.

use std::path::PathBuf;
use std::process::ExitCode;

use autoxide_host::migration::MigrationLock;
use autoxide_kernel::database::Database;
use autoxide_kernel::unstable::migration::Migrator;

mod backups;
mod report;

pub(crate) use report::{Check, Outcome, RecentBackup, Report};
use report::{render, rollback_plan};

use super::{report_failure, report_invalid_configuration, run_with_observability};
use crate::compatibility::{self, MANUAL_STEPS, ManualStep};
use crate::releases::{Installed, MigrationReleases};
use crate::settings::{self, Settings};
use crate::startup::LOCK_WAIT;

/// Tuổi tối đa của bản sao lưu định kỳ mà `--backup recent` nhận, khi không nêu `--backup-max-age-hours`.
const DEFAULT_MAX_AGE_HOURS: u64 = 24;
/// `--backup recent`: bản định kỳ được dựa vào được ghim (không bị `AUTOXIDE_BACKUP_KEEP` xoá) chừng này ngày.
const PIN_DAYS: i64 = 30;

/// Cách sao lưu trước khi migrate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum BackupMode {
    /// Take a backup now, into `--backup-dir` (default).
    Now,
    /// Take none: rely on the newest good scheduled backup, which must be newer than
    /// `--backup-max-age-hours`.
    Recent,
}

#[derive(Debug, Clone, Default, clap::Args)]
pub struct Arguments {
    /// Directory for the backup taken before the first migration; created when missing, must be
    /// empty. Default: `backups/upgrade-<from>-to-<to>-<time>` in the current directory (inside a
    /// container, mount it on a volume).
    #[arg(long, conflicts_with = "no_backup")]
    backup_dir: Option<PathBuf>,
    /// How to back up before migrating: `now` (default) takes a backup; `recent` takes none and instead
    /// requires a good scheduled backup (AUTOXIDE_BACKUP_INTERVAL_HOURS) newer than
    /// `--backup-max-age-hours`.
    #[arg(long, value_enum, value_name = "MODE", conflicts_with = "no_backup")]
    backup: Option<BackupMode>,
    /// With `--backup recent`: the oldest scheduled backup accepted, in hours (default 24).
    #[arg(
        long,
        value_name = "HOURS",
        requires = "backup",
        value_parser = clap::value_parser!(u64).range(1..=720)
    )]
    backup_max_age_hours: Option<u64>,
    /// After a successful upgrade, delete the oldest `upgrade-…` backups in `backups/` (the default
    /// place), keeping this many of the newest, this run's included. Only folders named `upgrade-…`
    /// that hold a `backup.json` are ever removed. Without it nothing is deleted.
    #[arg(long, value_name = "N", conflicts_with = "backup_dir", value_parser = clap::value_parser!(u16).range(1..))]
    keep: Option<u16>,
    /// Upgrade without a backup: only when you have another way back (a point-in-time recovery
    /// of the database, a snapshot of the volume).
    #[arg(long)]
    no_backup: bool,
    /// Back up even when the database has tables that hold rows but belong to no module of this
    /// program (a module removed from the build, a table made by hand): they are left out of the
    /// backup and listed in its `backup.json`. Without it such tables stop the upgrade before
    /// anything is migrated (`--dry-run` shows it).
    #[arg(long, conflicts_with = "no_backup")]
    leave_out_unowned: bool,
    /// Confirm that a manual step of the upgrade is done (repeat for each); the command lists the
    /// steps it needs and refuses until each is confirmed.
    #[arg(long = "confirm", value_name = "ID")]
    confirm: Vec<String>,
    /// Only check and print what would be done; changes nothing and takes no backup.
    #[arg(long)]
    dry_run: bool,
    /// Print the report as JSON (for scripts and AI agents) instead of text.
    #[arg(long)]
    json: bool,
}

pub fn run(arguments: &Arguments) -> ExitCode {
    let settings = match settings::load() {
        Ok(settings) => settings,
        Err(errors) => return report_invalid_configuration(&errors),
    };
    let config = settings.config.clone();
    let reload = || settings::load().map_err(|errors| errors.to_string());
    let report = match run_with_observability(&config, execute(arguments, settings, reload)) {
        Ok(report) => report,
        // `--json`: script luôn nhận JSON trên stdout; lời đầy đủ (có thể nêu địa chỉ database) chỉ ra stderr.
        Err(error) if arguments.json => {
            eprintln!("autoxide: {error}");
            Report { message: Some(clean(&error)), ..Report::new(Outcome::Failed, None) }
        }
        Err(error) => return report_failure(&error),
    };
    if arguments.json {
        match serde_json::to_string_pretty(&report) {
            Ok(json) => println!("{json}"),
            Err(error) => return report_failure(&error.to_string()),
        }
    } else {
        print!("{}", render(&report));
    }
    report.exit_code()
}

/// Lời báo cho báo cáo: báo cáo không bao giờ chứa địa chỉ database (URL có thể mang mật khẩu, kể
/// cả ở tham số `?password=` mà phần che mật khẩu không thấy). Lời có chuỗi kết nối — URL (`://`) hay dạng
/// `khoá=giá trị` của libpq (`password=`) — thì thay bằng lời chung; bản đầy đủ ghi vào log. Chỉ chữ "password" thì
/// không: migration hỏng ở cột `password_hash` phải được báo nguyên văn.
fn clean(error: &str) -> String {
    let lower = error.to_ascii_lowercase();
    // Chuỗi kết nối dạng `khoá=giá trị` của libpq nêu địa chỉ ở `host=` / `hostaddr=` dù không có mật khẩu.
    let secret = ["://", "password=", "passwd=", "sslpassword=", "host=", "hostaddr="]
        .iter()
        .any(|mark| lower.contains(mark));
    if secret {
        tracing::warn!(error = %error, "upgrade: database error (left out of the report)");
        "cannot connect to or read this database; the full error, which names its address, is in the log"
            .to_owned()
    } else {
        error.to_owned()
    }
}

/// Toàn bộ lệnh; `reload` đọc lại cấu hình cho bản sao lưu và `doctor` (mỗi việc dựng chương trình riêng).
pub(crate) async fn execute(
    arguments: &Arguments,
    settings: Settings,
    reload: impl Fn() -> Result<Settings, String>,
) -> Result<Report, String> {
    execute_with(arguments, settings, reload, MANUAL_STEPS).await
}

/// Như [`execute`] với bảng bước tay `steps` (test thử bước tay giả).
pub(crate) async fn execute_with(
    arguments: &Arguments,
    settings: Settings,
    reload: impl Fn() -> Result<Settings, String>,
    steps: &[ManualStep],
) -> Result<Report, String> {
    // Mọi chương trình lệnh dựng (chính nó, bản sao lưu, `doctor`) dùng pool nhỏ.
    let settings = super::command_pools(settings);
    let reload = || reload().map(super::command_pools);
    let releases = MigrationReleases::embedded()?;
    let migrator = settings.modules.migrator().map_err(|error| error.to_string())?;
    // Chưa có file SQLite: lập kế hoạch mà không mở — mở là tạo file database, file khoá và thư mục.
    if arguments.dry_run
        && let Some(file) = settings.config.database.url.sqlite_path().filter(|file| !file.exists())
    {
        return Ok(plan_new_file(&migrator, &file));
    }
    let mut lock = MigrationLock::acquire(&settings.config.database, LOCK_WAIT)
        .await
        .map_err(|error| error.to_string())?;
    let database =
        Database::connect(&settings.config.database).await.map_err(|error| error.to_string())?;
    let context = Context {
        modules: &settings.modules,
        releases: &releases,
        migrator: &migrator,
        database: &database,
        steps,
    };
    let outcome = locked(arguments, &context, &mut lock, &reload).await;
    let closed = database.close().await.map_err(|error| format!("database: {error}"));
    if let Err(error) = lock.release().await {
        tracing::warn!(error = %error, "cannot release the migration lock");
    }
    let mut report = outcome?;
    closed?;
    // `doctor` sau khi thả khoá: nó dựng cả chương trình như máy chủ. Không đọc lại được cấu hình thì chỉ báo: database
    // đã nâng xong.
    if report.outcome == Outcome::Done {
        report.doctor_failed = match reload() {
            Ok(settings) => super::doctor::failed_checks(settings)
                .await
                .into_iter()
                .map(|(name, message)| Check { name, message: clean(&message) })
                .collect(),
            Err(error) => vec![Check { name: "configuration".to_owned(), message: error }],
        };
    }
    Ok(report)
}

/// `--dry-run` khi file SQLite `file` chưa có: cài mới, mọi migration của module đang bật (module tắt chỉ migrate ở nơi đã cài).
fn plan_new_file(migrator: &Migrator, file: &std::path::Path) -> Report {
    let dormant = migrator.where_installed_modules();
    let turned_on =
        |name: &String| name.split_once('/').is_none_or(|(module, _)| !dormant.contains(&module));
    let mut report = Report::new(Outcome::Planned, None);
    report.pending = migrator.names().iter().filter(|name| turned_on(name)).count();
    report.message = Some(format!(
        "there is no database file `{}` yet, so this is a new install; if you expected a database there, \
         DATABASE_URL names the wrong file or a volume is not mounted",
        file.file_name().unwrap_or(file.as_os_str()).display()
    ));
    if let Some(warning) = backups::fresh_install_warning(std::path::Path::new(backups::DIRECTORY))
    {
        add_message(&mut report, warning);
    }
    report
}

struct Context<'a> {
    modules: &'a autoxide_kernel::unstable::module::Modules,
    releases: &'a MigrationReleases,
    migrator: &'a Migrator,
    database: &'a Database,
    steps: &'a [ManualStep],
}

/// Mọi việc dưới khoá migration.
async fn locked(
    arguments: &Arguments,
    context: &Context<'_>,
    lock: &mut MigrationLock,
    reload: &impl Fn() -> Result<Settings, String>,
) -> Result<Report, String> {
    let current = env!("CARGO_PKG_VERSION");
    let states = match context.migrator.status(context.database).await {
        Ok(states) => states,
        Err(error) => {
            let message = match error.database_newer() {
                Some(newer) => newer.error().message(),
                None => clean(&error.to_string()),
            };
            return Ok(Report::refused(None, message));
        }
    };
    let applied: Vec<String> = states
        .iter()
        .filter(|state| state.applied)
        .map(|state| format!("{}/{}", state.module, state.name))
        .collect();
    let installed = context.releases.installed(applied.iter().map(String::as_str));
    let from = installed.release().map(str::to_owned);
    if let Err(message) =
        compatibility::check(&installed, current, context.steps, &arguments.confirm)
    {
        return Ok(Report::refused(from, message));
    }
    let mut report = Report::new(Outcome::Planned, from.clone());
    report.pending = states.iter().filter(|state| !state.applied).count();
    let has_work = report.pending > 0;
    let mode = (!arguments.no_backup && installed != Installed::Fresh)
        .then(|| arguments.backup.unwrap_or(BackupMode::Now));
    // `--backup recent` chỉ đọc sổ sao lưu: kiểm cả khi `--dry-run`, để xem trước biết lệnh thật có bị từ chối không.
    if mode == Some(BackupMode::Recent) && has_work {
        if arguments.backup_dir.is_some() {
            return Ok(Report::refused(
                from,
                "`--backup-dir` names where to take a backup, but `--backup recent` takes none: drop one of \
                 them"
                    .to_owned(),
            ));
        }
        let max_age = arguments.backup_max_age_hours.unwrap_or(DEFAULT_MAX_AGE_HOURS);
        match recent_backup(context.database, max_age, reload).await {
            Ok(found) => report.recent_backup = Some(found),
            Err(message) => {
                return Ok(Report { outcome: Outcome::Refused, message: Some(message), ..report });
            }
        }
    }
    // Bảng không thuộc module nào sẽ làm bản sao lưu dừng: báo ngay, kể cả khi `--dry-run`.
    if mode == Some(BackupMode::Now)
        && has_work
        && !arguments.leave_out_unowned
        && let Some(problem) =
            super::backup::unowned_problem(context.modules, context.database).await?
    {
        return Ok(Report::refused(
            from,
            format!(
                "{problem}; run again with `--leave-out-unowned` to back up without them, or with \
                 `--no-backup` when you have another way back"
            ),
        ));
    }
    // Database trống mà thư mục sao lưu đã có bản của lần nâng cấp trước: thường là database sai (Postgres lên bản chính
    // mới nên volume mới trống, volume chưa gắn, `DATABASE_URL` sai), không phải cài mới thật. Không chặn (cài mới thật
    // sau khi xoá database là việc có thật), chỉ báo — cả khi `--dry-run`.
    if installed == Installed::Fresh
        && has_work
        && let Some(warning) =
            backups::fresh_install_warning(std::path::Path::new(backups::DIRECTORY))
    {
        add_message(&mut report, warning);
    }
    // Migration từ chối database này (còn việc chỉ bản cũ làm được): báo ngay, cả khi `--dry-run`, không đợi sao lưu xong.
    if has_work && let Err(error) = context.migrator.check(context.database).await {
        return Ok(Report {
            outcome: Outcome::Refused,
            message: Some(clean(&error.to_string())),
            ..report
        });
    }
    if arguments.dry_run {
        return Ok(report);
    }
    if !has_work {
        report.outcome = Outcome::UpToDate;
        return Ok(report);
    }
    if let Some(message) = write_lock_held(context.database).await {
        return Ok(Report { outcome: Outcome::Refused, message: Some(message), ..report });
    }
    if mode == Some(BackupMode::Now) {
        let directory =
            arguments.backup_dir.clone().unwrap_or_else(|| default_backup_dir(from.as_deref()));
        let directory = std::path::absolute(&directory).unwrap_or(directory);
        if let Err(error) = super::backup::run_backup_of(
            reload()?,
            directory.clone(),
            if arguments.leave_out_unowned {
                autoxide_host::backup::UnownedTables::LeaveOut
            } else {
                autoxide_host::backup::UnownedTables::Refuse
            },
        )
        .await
        {
            return Ok(Report {
                outcome: Outcome::Refused,
                message: Some(format!(
                    "the backup before upgrading failed, nothing was migrated: {}. Fix it and run again, or run \
                     with `--no-backup` when you have another way back",
                    clean(&error)
                )),
                ..report
            });
        }
        report.backup = Some(directory.display().to_string());
    }

    // Bản sao lưu có thể chạy hàng giờ: trên Postgres kết nối giữ khoá rớt (proxy cắt kết nối rỗi, failover) thì khoá
    // tự nhả mà không ai báo, và một máy chủ khởi động có thể migrate cùng lúc. Kiểm lại ngay trước khi migrate.
    if let Err(error) = lock.verify().await {
        return Ok(Report {
            outcome: Outcome::Refused,
            message: Some(format!("{error}; nothing was migrated")),
            ..report
        });
    }
    let migrated = context.migrator.up(context.database).await;
    // Bản định kỳ làm đường lui: ghim ngay khi `kernel_backups` có cột ghim (sau migration của nó), trước khi lượt định kỳ
    // kế tiếp kịp xoá theo `AUTOXIDE_BACKUP_KEEP`. Cả khi nâng hỏng giữa chừng (cột có thể đã có).
    pin_recent(context.database, &mut report).await;
    match migrated {
        Ok(applied) => {
            report.applied = applied.len();
            report.outcome = Outcome::Done;
        }
        Err(error) => {
            // Mỗi migration chạy trong transaction riêng: các migration trước cái hỏng đã áp dụng, nên vẫn cần đường lui.
            report.outcome = Outcome::Failed;
            add_message(&mut report, clean(&error.to_string()));
            // Lần chạy lại không tự dùng lại bản này: không biết từ đó có ai ghi vào database không (hỏng ở migration đầu
            // tiên thì máy chủ bản cũ vẫn chạy được). Người vận hành biết, nên chỉ cách bỏ bản thừa.
            if report.backup.is_some() {
                add_message(
                    &mut report,
                    "Running again takes another backup, of the database as it is now; when nothing wrote to it since \
                     this backup, `--no-backup` skips that. Keep this one until the upgrade is done"
                        .to_owned(),
                );
            }
            report.rollback = rollback_plan(&report);
            return Ok(report);
        }
    }
    if let Some(keep) = arguments.keep {
        let current = report.backup.as_deref().map(std::path::Path::new);
        let removed =
            backups::prune(std::path::Path::new(backups::DIRECTORY), usize::from(keep), current);
        report.pruned_backups = removed.iter().map(|path| path.display().to_string()).collect();
    }
    report.rollback = rollback_plan(&report);
    Ok(report)
}

/// `--backup recent`: bản sao lưu định kỳ (`kernel_backups`) tốt mới nhất, mới hơn `max_age_hours`, mà manifest còn
/// trong kho file (dòng `succeeded` thôi chưa đủ: file có thể đã bị xoá tay). Không có thì trả lý do từ chối.
async fn recent_backup(
    control: &Database,
    max_age_hours: u64,
    reload: &impl Fn() -> Result<Settings, String>,
) -> Result<RecentBackup, String> {
    let newest = autoxide_host::backup::scheduled::newest_good(control).await.map_err(|error| {
        format!(
            "`--backup recent`: cannot read the scheduled backups ({}); take a backup now instead (drop \
             `--backup recent`)",
            clean(&super::describe_error(&error))
        )
    })?;
    let now = autoxide_kernel::time::Timestamp::now().as_unix_seconds();
    let oldest =
        now.saturating_sub(i64::try_from(max_age_hours.saturating_mul(3600)).unwrap_or(i64::MAX));
    let Some(good) = newest.filter(|good| good.finished_at.as_unix_seconds() >= oldest) else {
        return Err(format!(
            "`--backup recent`: no good scheduled backup newer than {max_age_hours} hour(s); nothing was \
             migrated. Wait for the next scheduled backup (AUTOXIDE_BACKUP_INTERVAL_HOURS), raise \
             `--backup-max-age-hours`, or take a backup now (drop `--backup recent`)"
        ));
    };
    if !has_manifest(&good, reload).await? {
        return Err(
            "`--backup recent`: the newest scheduled backup is recorded but its files are gone from the file \
             storage; nothing was migrated. Take a backup now (drop `--backup recent`)"
                .to_owned(),
        );
    }
    Ok(RecentBackup {
        id: good.id,
        storage_prefix: good.storage_prefix,
        finished_at: good.finished_at.to_string(),
    })
}

/// Bản `good` còn manifest (`backup.json`) trong kho file không. Kho file chỉ có khi chương trình chạy module `files`:
/// dựng chương trình như `autoxide backup` (không đòi migrate).
async fn has_manifest(
    good: &autoxide_host::backup::scheduled::GoodBackup,
    reload: &impl Fn() -> Result<Settings, String>,
) -> Result<bool, String> {
    let runtime = crate::runtime::start(reload()?, crate::runtime::Migrations::Ignore).await?;
    let storage = runtime.modules.api::<dyn autoxide_kernel::unstable::storage::Storage>();
    let result = match storage {
        None => {
            Err("`--backup recent`: no file storage (module `files`) to read the scheduled backup \
                     from; take a backup now (drop `--backup recent`)"
                .to_owned())
        }
        Some(storage) => {
            let key = format!("{}{}", good.storage_prefix, autoxide_host::backup::MANIFEST);
            storage.head(&key).await.map(|found| found.is_some()).map_err(|error| {
                format!(
                    "`--backup recent`: cannot read the file storage: {}",
                    clean(&super::describe_error(&error))
                )
            })
        }
    };
    let _ = runtime.close().await;
    result
}

/// Thêm `text` vào lời báo của báo cáo, không đè lời đã có (vd cảnh báo không ghim được bản sao lưu).
fn add_message(report: &mut Report, text: String) {
    report.message = Some(match report.message.take() {
        Some(earlier) => format!("{text}. Also: {earlier}"),
        None => text,
    });
}

/// SQLite: thử lấy quyền ghi một lần trước khi sao lưu và migrate. Trả lời báo kèm cách xử lý khi bên khác giữ khoá quá thời
/// gian chờ; `None` khi ghi được, hay khi hỏng vì lý do khác (bước migrate báo lỗi đó như cũ). Hỏi ở đây vì lỗi lúc áp
/// migration chỉ còn là chữ, không còn mã lỗi của database để nhận ra khoá. Postgres: khoá theo dòng / bảng, không có gì để thử.
async fn write_lock_held(database: &Database) -> Option<String> {
    if database.backend() != autoxide_kernel::config::DatabaseBackend::Sqlite {
        return None;
    }
    let error = match database.begin_write().await {
        // Thả ngay (rollback): chỉ hỏi, không ghi gì.
        Ok(transaction) => transaction.rollback().await.err()?,
        Err(error) => error,
    };
    autoxide_kernel::unstable::db::is_transient(&error).then(|| {
        format!(
            "another process is holding the write lock of the database (a long write, a migration, a backup or an open \
             SQLite shell). Nothing was changed: wait for that process or stop it, then run again; \
             `AUTOXIDE_DATABASE_WAIT_SECONDS` sets how many seconds to wait for the lock. Cause: {}",
            clean(&error.to_string())
        )
    })
}

/// Ghim bản định kỳ `report.recent_backup` (nếu có) `PIN_DAYS` ngày. Không ghim được thì nói trong báo cáo (đường lui
/// vẫn còn tới khi lượt định kỳ xoá nó).
async fn pin_recent(control: &Database, report: &mut Report) {
    let Some(recent) = &report.recent_backup else { return };
    let now = autoxide_kernel::time::Timestamp::now().as_unix_seconds();
    let until = autoxide_kernel::time::Timestamp::from_unix_seconds(now + PIN_DAYS * 24 * 3600)
        .unwrap_or_else(autoxide_kernel::time::Timestamp::now);
    if let Err(error) = autoxide_host::backup::scheduled::pin(control, recent.id, until).await {
        tracing::warn!(error = %error, "cannot pin the scheduled backup the upgrade relies on");
        report.message = Some(format!(
            "the scheduled backup in `recent_backup` could not be pinned ({}): copy it out of the file \
             storage before AUTOXIDE_BACKUP_KEEP newer ones replace it",
            clean(&super::describe_error(&error))
        ));
    }
}

/// `backups/upgrade-<from>-to-<to>-<giờ UTC>`: tên có giờ, chạy lại sau khi hỏng không đụng bản trước.
fn default_backup_dir(from: Option<&str>) -> PathBuf {
    let time = autoxide_kernel::time::Timestamp::now().to_string();
    let time: String = time.chars().filter(char::is_ascii_alphanumeric).take(15).collect();
    PathBuf::from("backups").join(format!(
        "upgrade-{}-to-{}-{time}",
        from.unwrap_or("unknown"),
        env!("CARGO_PKG_VERSION")
    ))
}

#[cfg(test)]
mod tests;
