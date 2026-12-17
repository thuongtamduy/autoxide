//! Lệnh `autoxide upgrade`: nâng database
//! chính và mọi placement lên bản của binary này trong một lệnh.
//!
//! 1. Giữ khoá migration chính (như `migrate up`), đọc trạng thái database chính. Database mới hơn binary: từ chối
//!    (`kernel.database_newer`).
//! 2. Đoán bản đang cài từ bảng phát hành nhúng (`releases.rs`), kiểm bảng tương thích (`compatibility.rs`): bản quá
//!    cũ hay còn bước tay chưa `--confirm` thì từ chối, không đổi gì.
//! 3. Đếm migration chờ của database chính và mọi placement; `--dry-run` dừng ở đây. Không có gì chờ: xong.
//! 4. Sao lưu database chính và mọi placement còn migration chờ, kèm kho file (`autoxide backup`, `--all` ở chế độ
//!    `multi`) — BÊN TRONG lệnh, trước migration đầu tiên. Không sao lưu được thì dừng, trừ khi có `--no-backup`.
//!    `--backup recent`: không sao lưu mà đòi bản sao lưu định kỳ đủ mới của từng database đó. Cài mới (chưa có
//!    migration nào) thì không có gì để sao lưu.
//! 5. Migrate database chính rồi các placement (`Placements::upgrade_report`, lượt `kind = upgrade`, `--parallel`
//!    placement một lúc): placement hỏng không chặn các placement khác. Chạy lại thì làm tiếp phần còn lại (và chỉ
//!    sao lưu phần còn lại).
//! 6. Thả khoá, chạy lại các bước kiểm của `doctor`, in báo cáo (chữ hay `--json`) kèm đường quay về.
//!
//! Mã thoát: 0 xong (hay không có gì làm), 1 hỏng hay bị từ chối, 2 cấu hình sai, 3 xong trừ vài placement.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::ExitCode;

use autoxide_host::migration::MigrationLock;
use autoxide_host::tenancy::{Placements, UpgradeRun};
use autoxide_kernel::database::Database;
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_kernel::unstable::tenancy::{
    DatabaseRegistry, MAIN_PLACEMENT, PlacementId, TenancyMode,
};
use serde::Serialize;

mod backups;

use super::{EXIT_FAILURE, report_failure, report_invalid_configuration, run_with_observability};
use crate::compatibility::{self, MANUAL_STEPS, ManualStep};
use crate::releases::{Installed, MigrationReleases};
use crate::settings::{self, Settings};
use crate::startup::LOCK_WAIT;

/// Mã thoát khi database chính đã nâng mà vài placement hỏng.
pub const EXIT_PARTIAL: u8 = 3;

/// Số placement migrate cùng lúc khi không nêu `--parallel`.
const DEFAULT_PARALLEL: u16 = 2;
/// Tuổi tối đa của bản sao lưu định kỳ mà `--backup recent` nhận, khi không nêu `--backup-max-age-hours`.
const DEFAULT_MAX_AGE_HOURS: u64 = 24;
/// `--backup recent`: bản định kỳ được dựa vào được ghim (không bị `AUTOXIDE_BACKUP_KEEP` xoá) chừng này ngày.
const PIN_DAYS: i64 = 30;
/// Migration của kernel tạo sổ lượt (`kernel_migration_runs`, đọc lượt nâng cấp dở) và `kernel_backups`.
const KERNEL_TABLES: &str = "kernel/m0001_create_kernel";

/// Cách sao lưu trước khi migrate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum BackupMode {
    /// Take a backup now, into `--backup-dir` (default).
    Now,
    /// Take none: rely on the newest good scheduled backup of each database, which must be newer
    /// than `--backup-max-age-hours`.
    Recent,
}

#[derive(Debug, Clone, Default, clap::Args)]
pub struct Arguments {
    /// Directory for the backup taken before the first migration; created when missing, must be
    /// empty. Default: `backups/upgrade-<from>-to-<to>-<time>` in the current directory (inside a
    /// container, mount it on a volume).
    #[arg(long, conflicts_with = "no_backup")]
    backup_dir: Option<PathBuf>,
    /// How to back up before migrating: `now` (default) backs up the main database and every
    /// tenant database that has pending migrations; `recent` takes no backup and instead requires
    /// a good scheduled backup (AUTOXIDE_BACKUP_INTERVAL_HOURS) of each of those databases, newer
    /// than `--backup-max-age-hours`.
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
    /// Tenant databases (placements) migrated at the same time (1 to 16, default 2). Always 1
    /// when the main database is SQLite.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u16).range(1..=16))]
    parallel: Option<u16>,
    /// Upgrade without a backup: only when you have another way back (a point-in-time recovery
    /// of the database, a snapshot of the volume).
    #[arg(long)]
    no_backup: bool,
    /// Back up even when a database has tables that hold rows but belong to no module of this
    /// program (a module removed from the build, a table made by hand): they are left out of the
    /// backup and listed in its `backup.json`. Without it such tables stop the upgrade before
    /// anything is migrated (`--dry-run` shows it for the main database).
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

/// Lời báo của một database cho báo cáo: báo cáo không bao giờ chứa địa chỉ database (URL có thể mang mật khẩu, kể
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

/// Kết quả của lệnh.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Outcome {
    /// Không có migration nào chờ.
    UpToDate,
    /// `--dry-run`: chỉ lập kế hoạch.
    Planned,
    /// Mọi database đã nâng.
    Done,
    /// Database chính đã nâng, vài placement hỏng (chạy lại sau khi sửa).
    Partial,
    /// Database chính không nâng được.
    Failed,
    /// Từ chối trước khi đổi gì (bản quá cũ, bước tay chưa xác nhận, database mới hơn, sao lưu hỏng).
    Refused,
}

/// Báo cáo; dạng JSON là hợp đồng với script và agent.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Report {
    pub(crate) outcome: Outcome,
    /// Bản đang cài, đoán từ migration đã áp dụng; `null` khi cài mới hay cũ hơn bảng phát hành.
    pub(crate) from: Option<String>,
    pub(crate) to: &'static str,
    /// Lý do từ chối hay hỏng.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) message: Option<String>,
    /// Thư mục bản sao lưu (tuyệt đối), khi đã sao lưu.
    pub(crate) backup: Option<String>,
    /// `--backup recent`: bản sao lưu định kỳ dùng làm đường lui, từng database (đã ghim `PIN_DAYS` ngày).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) recent_backups: Vec<RecentBackup>,
    /// Lần chạy trước tới cùng bản chưa xong (vài placement hỏng): chỗ nó đã sao lưu — đường lui của lần nâng này.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) earlier_backup: Option<String>,
    /// Lần chạy này làm tiếp một lần nâng dở: bản sao lưu của lần này (nếu có) có database chính đã ở bản mới, không
    /// phải đường lui.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) continues_earlier: bool,
    /// Số placement migrate cùng lúc (sau khi áp giới hạn của SQLite).
    pub(crate) parallel: usize,
    /// `main` trước, rồi từng placement theo tên.
    pub(crate) databases: Vec<DatabaseReport>,
    /// Bước kiểm của `doctor` hỏng sau khi nâng.
    pub(crate) doctor_failed: Vec<Check>,
    /// Cách quay về bản trước, từng bước.
    pub(crate) rollback: Vec<String>,
    /// `--keep`: các bản sao lưu cũ đã xoá.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) pruned_backups: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct DatabaseReport {
    pub(crate) name: String,
    /// Migration chờ trước khi nâng.
    pub(crate) pending: usize,
    /// Migration đã áp dụng ở lượt này.
    pub(crate) applied: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}

/// Bản sao lưu định kỳ mới nhất của một database (`--backup recent`).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct RecentBackup {
    pub(crate) id: String,
    pub(crate) database: String,
    /// Thư mục trong kho file (`kernel/backups/<database>/<id>/`).
    pub(crate) storage_prefix: String,
    /// Lúc xong (UTC, RFC 3339).
    pub(crate) finished_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct Check {
    pub(crate) name: String,
    pub(crate) message: String,
}

impl Report {
    fn new(outcome: Outcome, from: Option<String>) -> Self {
        Report {
            outcome,
            from,
            to: env!("CARGO_PKG_VERSION"),
            message: None,
            backup: None,
            recent_backups: Vec::new(),
            earlier_backup: None,
            continues_earlier: false,
            parallel: 1,
            databases: Vec::new(),
            doctor_failed: Vec::new(),
            rollback: Vec::new(),
            pruned_backups: Vec::new(),
        }
    }

    fn refused(from: Option<String>, message: String) -> Self {
        Report { message: Some(message), ..Report::new(Outcome::Refused, from) }
    }

    fn exit_code(&self) -> ExitCode {
        match self.outcome {
            Outcome::UpToDate | Outcome::Planned | Outcome::Done => ExitCode::SUCCESS,
            Outcome::Partial => ExitCode::from(EXIT_PARTIAL),
            Outcome::Failed | Outcome::Refused => ExitCode::from(EXIT_FAILURE),
        }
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
    let mut main_lock = MigrationLock::acquire(&settings.config.database, LOCK_WAIT)
        .await
        .map_err(|error| error.to_string())?;
    let database =
        Database::connect(&settings.config.database).await.map_err(|error| error.to_string())?;
    let registry = autoxide_host::tenancy::registry(
        database.clone(),
        settings.config.database.clone(),
        settings.config.tenancy.clone(),
    );
    let outcome = match autoxide_host::tenancy::placements(&settings.modules, &registry) {
        Ok(placements) => {
            let context = Context {
                modules: &settings.modules,
                releases: &releases,
                migrator: &migrator.keyed_on(&database),
                database: &database,
                registry: &registry,
                placements: &placements,
                multi: registry.mode() == TenancyMode::Multi,
                steps,
            };
            locked(arguments, &context, &mut main_lock, &reload).await
        }
        Err(error) => Err(error.to_string()),
    };
    // Pool của từng placement (mở khi lập kế hoạch và khi migrate) đóng trước khi `doctor` dựng chương trình riêng của
    // nó: không thì mỗi bước giữ thêm kết nối tới mọi placement tới hết lệnh, và Postgres bận có thể hết chỗ
    // (`too many clients` → "pool timed out" ở placement đang migrate).
    autoxide_host::tenancy::close_placements(&registry).await;
    let closed = database.close().await.map_err(|error| format!("database: {error}"));
    if let Err(error) = main_lock.release().await {
        tracing::warn!(error = %error, "cannot release the migration lock");
    }
    let mut report = outcome?;
    closed?;
    // `doctor` sau khi thả khoá: nó dựng cả chương trình như máy chủ. Không đọc lại được cấu hình thì chỉ báo: database
    // đã nâng xong.
    if matches!(report.outcome, Outcome::Done | Outcome::Partial) {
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

struct Context<'a> {
    modules: &'a autoxide_kernel::unstable::module::Modules,
    releases: &'a MigrationReleases,
    migrator: &'a Migrator,
    database: &'a Database,
    registry: &'a DatabaseRegistry,
    placements: &'a Placements,
    multi: bool,
    steps: &'a [ManualStep],
}

/// Mọi việc dưới khoá migration chính.
async fn locked(
    arguments: &Arguments,
    context: &Context<'_>,
    main_lock: &mut MigrationLock,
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
    let mut from = installed.release().map(str::to_owned);
    if let Err(message) =
        compatibility::check(&installed, current, context.steps, &arguments.confirm)
    {
        return Ok(Report::refused(from, message));
    }
    // Chạy lại sau một lần tới cùng bản chưa xong: database chính đã ở bản mới, nên bản đi và chỗ sao lưu lấy từ lượt
    // `upgrade` dở đó. Database chính chưa có cột của lượt thì chưa từng có lượt như vậy.
    // Không đọc được sổ lượt: không biết có lần nâng dở hay không — coi như có (`continues_earlier`), để không bao giờ nêu
    // bản sao lưu của lần chạy này (có thể đã ở bản mới) như bản trước nâng cấp.
    let mut ledger_unreadable = false;
    let earlier = if applied.iter().any(|name| name == KERNEL_TABLES) {
        match context.placements.unfinished_upgrade(current).await {
            Ok(earlier) => earlier,
            Err(error) => {
                tracing::warn!(error = %error, "upgrade: cannot read the earlier upgrade run");
                ledger_unreadable = true;
                None
            }
        }
    } else {
        None
    };
    if let Some(earlier) = &earlier
        && earlier.from.is_some()
    {
        from.clone_from(&earlier.from);
    }

    let mut report = Report::new(Outcome::Planned, from.clone());
    report.databases.push(DatabaseReport {
        name: "main".to_owned(),
        pending: states.iter().filter(|state| !state.applied).count(),
        applied: 0,
        error: None,
    });
    // Placement chỉ có ở chế độ `multi`, và sổ placement chỉ có khi database chính đã có bảng của kernel.
    report.continues_earlier = earlier.is_some() || ledger_unreadable;
    report.earlier_backup = earlier.and_then(|earlier| earlier.backup);
    if context.multi && installed != Installed::Fresh {
        let (placements, oldest, refusal) = plan_placements(context, arguments).await?;
        report.databases.extend(placements);
        if let Some(message) = refusal {
            return Ok(Report { outcome: Outcome::Refused, message: Some(message), ..report });
        }
        // Bản đi là bản cũ nhất trong các database: placement còn ở bản cũ khi database chính đã nâng.
        if let Some(oldest) = oldest
            && report.from.as_deref().is_none_or(|from| {
                crate::releases::compare(&oldest, from) == std::cmp::Ordering::Less
            })
        {
            report.from = Some(oldest);
        }
    }
    let from = report.from.clone();
    report.parallel = context
        .placements
        .effective_parallel(usize::from(arguments.parallel.unwrap_or(DEFAULT_PARALLEL)));
    let has_work = report.databases.iter().any(|entry| entry.pending > 0 || entry.error.is_some());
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
        match recent_backups(context.database, &report.databases, max_age, reload).await {
            Ok(found) => report.recent_backups = found,
            Err(message) => {
                return Ok(Report { outcome: Outcome::Refused, message: Some(message), ..report });
            }
        }
    }
    // Bảng không thuộc module nào sẽ làm bản sao lưu dừng: báo ngay, kể cả khi `--dry-run` (database chính; placement
    // thì lúc sao lưu thật).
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
    if arguments.dry_run {
        return Ok(report);
    }
    if !has_work {
        report.outcome = Outcome::UpToDate;
        return Ok(report);
    }
    // Pool mở để đọc trạng thái từng placement không dùng tới trong lúc sao lưu (bản sao lưu dựng chương trình riêng,
    // pool riêng): đóng trước, để lệnh không giữ hai bộ kết nối tới mọi placement cùng lúc. Lúc migrate mở lại.
    autoxide_host::tenancy::close_placements(context.registry).await;

    if mode == Some(BackupMode::Now) {
        let directory =
            arguments.backup_dir.clone().unwrap_or_else(|| default_backup_dir(from.as_deref()));
        let directory = std::path::absolute(&directory).unwrap_or(directory);
        // Chỉ placement còn migration chờ: chạy lại sau khi vài placement hỏng không sao lưu lại phần đã nâng.
        let behind: BTreeSet<String> = report.databases[1..]
            .iter()
            .filter(|entry| entry.pending > 0 || entry.error.is_some())
            .map(|entry| entry.name.clone())
            .collect();
        if let Err(error) = super::backup::run_backup_of(
            reload()?,
            directory.clone(),
            context.multi,
            Some(&behind),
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
    if let Err(error) = main_lock.verify().await {
        return Ok(Report {
            outcome: Outcome::Refused,
            message: Some(format!("{error}; nothing was migrated")),
            ..report
        });
    }
    // Database chính trước, riêng: biết chắc nó đã nâng hay chưa, dù phần placement hỏng sau đó.
    let migrated = context.migrator.up(context.database).await;
    // Bản định kỳ làm đường lui: ghim ngay khi database chính có cột (sau migration của nó), trước khi lượt định kỳ kế
    // tiếp kịp xoá theo `AUTOXIDE_BACKUP_KEEP`. Cả khi database chính hỏng giữa chừng (cột có thể đã có).
    if !report.recent_backups.is_empty() {
        pin_recent(context.database, &mut report).await;
    }
    match migrated {
        Ok(applied) => report.databases[0].applied = applied.len(),
        Err(error) => {
            // Mỗi migration chạy trong transaction riêng: các migration trước cái hỏng đã áp dụng, nên vẫn cần đường lui.
            report.outcome = Outcome::Failed;
            add_message(&mut report, clean(&error.to_string()));
            report.rollback = rollback_plan(&report);
            return Ok(report);
        }
    }
    // Rồi mọi placement, ghi thành lượt `upgrade` (`main` không còn gì: bỏ qua phần của nó trong báo cáo).
    report.outcome = Outcome::Done;
    let backup = report.backup.clone().or_else(|| {
        (!report.recent_backups.is_empty()).then(|| {
            let prefixes: Vec<&str> =
                report.recent_backups.iter().map(|found| found.storage_prefix.as_str()).collect();
            format!("scheduled backups {}", prefixes.join(", "))
        })
    });
    let run = UpgradeRun::new(from.clone(), current)
        .parallel(report.parallel)
        // Bản sao lưu TRƯỚC khi nâng là của lần chạy đầu; lần chạy lại sao lưu database chính đã ở bản mới, không khôi
        // phục được bằng binary bản cũ — giữ bản của lần đầu trong sổ.
        .backup(if report.continues_earlier { report.earlier_backup.clone() } else { backup });
    match context.placements.upgrade_report(main_lock, &run).await {
        Ok(migrated) => {
            for done in migrated.done.iter().filter(|done| done.name != "main") {
                if let Some(entry) =
                    report.databases.iter_mut().find(|entry| entry.name == done.name)
                {
                    entry.applied = done.migrations.len();
                    entry.error = None;
                }
            }
            for failure in &migrated.failed {
                if let Some(entry) =
                    report.databases.iter_mut().find(|entry| entry.name == failure.name)
                {
                    entry.error = Some(clean(&failure.error));
                }
                report.outcome = Outcome::Partial;
            }
        }
        Err(error) => {
            report.outcome = Outcome::Partial;
            add_message(
                &mut report,
                format!(
                    "the main database is upgraded, but the tenant databases could not be migrated: {}",
                    clean(&super::describe_error(&error))
                ),
            );
        }
    }
    // Dọn bản cũ chỉ khi MỌI database đã nâng: placement còn hỏng thì chưa chắc đã không phải quay về bản sao lưu.
    if let Some(keep) = arguments.keep
        && report.outcome == Outcome::Done
    {
        let current = report.backup.as_deref().map(std::path::Path::new);
        let removed =
            backups::prune(std::path::Path::new(backups::DIRECTORY), usize::from(keep), current);
        report.pruned_backups = removed.iter().map(|path| path.display().to_string()).collect();
    }
    report.rollback = rollback_plan(&report);
    Ok(report)
}

/// `--backup recent`: bản sao lưu định kỳ (`kernel_backups`) tốt, mới hơn `max_age_hours`, của database chính khi nó còn
/// migration chờ và của mọi placement còn migration chờ, mà manifest còn trong kho file (dòng `succeeded` thôi chưa đủ: file
/// có thể đã bị xoá tay). Thiếu bản nào thì trả lý do từ chối. Sổ ghi theo tên database: tên placement là duy nhất và
/// không đổi được.
async fn recent_backups(
    control: &Database,
    databases: &[DatabaseReport],
    max_age_hours: u64,
    reload: &impl Fn() -> Result<Settings, String>,
) -> Result<Vec<RecentBackup>, String> {
    let latest = autoxide_host::backup::scheduled::newest_good(control).await.map_err(|error| {
        format!(
            "`--backup recent`: cannot read the scheduled backups ({}); take a backup now instead (drop \
             `--backup recent`)",
            clean(&super::describe_error(&error))
        )
    })?;
    let now = autoxide_kernel::time::Timestamp::now().as_unix_seconds();
    let oldest =
        now.saturating_sub(i64::try_from(max_age_hours.saturating_mul(3600)).unwrap_or(i64::MAX));
    let mut found = Vec::new();
    let mut missing = Vec::new();
    for entry in databases.iter().filter(|entry| entry.pending > 0 || entry.error.is_some()) {
        match latest.iter().find(|good| good.database == entry.name) {
            Some(good) if good.finished_at.as_unix_seconds() >= oldest => found.push(good.clone()),
            _ => missing.push(entry.name.clone()),
        }
    }
    if !missing.is_empty() {
        return Err(format!(
            "`--backup recent`: no good scheduled backup newer than {max_age_hours} hour(s) of: {}; nothing \
             was migrated. Wait for the next scheduled backup (AUTOXIDE_BACKUP_INTERVAL_HOURS), raise \
             `--backup-max-age-hours`, or take a backup now (drop `--backup recent`)",
            missing.join(", ")
        ));
    }
    let lost = missing_manifests(&found, reload).await?;
    if !lost.is_empty() {
        return Err(format!(
            "`--backup recent`: the scheduled backup of {} is recorded but its files are gone from the file \
             storage; nothing was migrated. Take a backup now (drop `--backup recent`)",
            lost.join(", ")
        ));
    }
    Ok(found
        .into_iter()
        .map(|good| RecentBackup {
            id: good.id.to_string(),
            database: good.database,
            storage_prefix: good.storage_prefix,
            finished_at: good.finished_at.to_string(),
        })
        .collect())
}

/// Database nào trong `found` không còn manifest (`backup.json`) trong kho file. Kho file chỉ có khi chương trình chạy
/// module `files`: dựng chương trình như `autoxide backup` (không đòi migrate).
async fn missing_manifests(
    found: &[autoxide_host::backup::scheduled::GoodBackup],
    reload: &impl Fn() -> Result<Settings, String>,
) -> Result<Vec<String>, String> {
    if found.is_empty() {
        return Ok(Vec::new());
    }
    let runtime = crate::runtime::start(reload()?, crate::runtime::Migrations::Ignore).await?;
    let storage = runtime.modules.api::<dyn autoxide_kernel::unstable::storage::Storage>();
    let result = async {
        let Some(storage) = storage else {
            return Err("`--backup recent`: no file storage (module `files`) to read the scheduled backups \
                        from; take a backup now (drop `--backup recent`)"
                .to_owned());
        };
        let mut lost = Vec::new();
        for good in found {
            let key = format!("{}{}", good.storage_prefix, autoxide_host::backup::MANIFEST);
            match storage.head(&key).await {
                Ok(Some(_)) => {}
                Ok(None) => lost.push(good.database.clone()),
                Err(error) => return Err(format!(
                    "`--backup recent`: cannot read the file storage: {}",
                    clean(&super::describe_error(&error))
                )),
            }
        }
        Ok(lost)
    }
    .await;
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

/// Ghim các bản định kỳ của `report.recent_backups` `PIN_DAYS` ngày. Không ghim được thì nói trong báo cáo (đường lui
/// vẫn còn tới khi lượt định kỳ xoá nó).
async fn pin_recent(control: &Database, report: &mut Report) {
    let ids: Vec<uuid::Uuid> =
        report.recent_backups.iter().filter_map(|found| found.id.parse().ok()).collect();
    let now = autoxide_kernel::time::Timestamp::now().as_unix_seconds();
    let until = autoxide_kernel::time::Timestamp::from_unix_seconds(now + PIN_DAYS * 24 * 3600)
        .unwrap_or_else(autoxide_kernel::time::Timestamp::now);
    if let Err(error) = autoxide_host::backup::scheduled::pin(control, &ids, until).await {
        tracing::warn!(error = %error, "cannot pin the scheduled backups the upgrade relies on");
        report.message = Some(format!(
            "the scheduled backups in `recent_backups` could not be pinned ({}): copy them out of the file \
             storage before AUTOXIDE_BACKUP_KEEP newer ones replace them",
            clean(&super::describe_error(&error))
        ));
    }
}

/// Migration chờ của từng placement, chỉ đọc (không đổi `schema_state` như `Placements::check`: máy chủ bản cũ đang chạy
/// thì khách vẫn được phục vụ khi xem trước). Trả kèm lý do từ chối:
/// - placement đã được bản mới hơn migrate: như database chính;
/// - có sao lưu mà placement không đọc được, hay trống: không sao lưu được thì không nâng. Trống lúc nâng cấp thường là
///   địa chỉ sai hay volume chưa gắn — placement mới đã được bản cũ migrate lúc thêm.
async fn plan_placements(
    context: &Context<'_>,
    arguments: &Arguments,
) -> Result<(Vec<DatabaseReport>, Option<String>, Option<String>), String> {
    let mut oldest: Option<String> = None;
    let no_backup = arguments.no_backup;
    let current = env!("CARGO_PKG_VERSION");
    let listed = context.placements.list().await.map_err(|error| super::describe_error(&error))?;
    let mut found = Vec::new();
    let mut problems = Vec::new();
    for placement in listed {
        let id = PlacementId::from_uuid(placement.id);
        if id == MAIN_PLACEMENT {
            continue;
        }
        let mut entry =
            DatabaseReport { name: placement.name.clone(), pending: 0, applied: 0, error: None };
        let states = match context.registry.placement_database(id).await {
            Ok(database) => context.migrator.status(&database).await,
            Err(error) => {
                entry.error = Some(clean(&super::describe_error(&error)));
                problems.push(format!("placement `{}` cannot be reached", placement.name));
                found.push(entry);
                continue;
            }
        };
        match states {
            Ok(states) => {
                entry.pending = states.iter().filter(|state| !state.applied).count();
                // Bảng tương thích cho TỪNG placement: lần nâng trước hỏng có thể để một placement ở bản rất cũ, hay
                // chưa qua bước tay mà database chính đã qua. Luôn chặn, kể cả `--no-backup`.
                let applied = states
                    .iter()
                    .filter(|state| state.applied)
                    .map(|state| format!("{}/{}", state.module, state.name));
                let installed = context
                    .releases
                    .installed(applied.collect::<Vec<_>>().iter().map(String::as_str));
                if installed != Installed::Fresh
                    && let Err(message) =
                        compatibility::check(&installed, current, context.steps, &arguments.confirm)
                {
                    let message = format!("placement `{}`: {message}", placement.name);
                    return Ok((found, oldest, Some(message)));
                }
                if let Some(release) = installed.release()
                    && oldest.as_deref().is_none_or(|known| {
                        crate::releases::compare(release, known) == std::cmp::Ordering::Less
                    })
                {
                    oldest = Some(release.to_owned());
                }
                if !states.is_empty() && entry.pending == states.len() {
                    entry.error = Some("its database has no Autoxide tables".to_owned());
                    problems.push(format!(
                        "placement `{}` has no Autoxide tables (check its address with `autoxide placement \
                         list`, and that its volume is mounted)",
                        placement.name
                    ));
                }
            }
            Err(error) => {
                if let Some(newer) = error.database_newer() {
                    return Ok((
                        found,
                        oldest,
                        Some(format!(
                            "placement `{}`: {}",
                            placement.name,
                            newer.error().message()
                        )),
                    ));
                }
                entry.error = Some(clean(&error.to_string()));
                problems.push(format!("placement `{}` cannot be read", placement.name));
            }
        }
        found.push(entry);
    }
    let refusal = (!no_backup && !problems.is_empty()).then(|| {
        format!(
            "{}: it cannot be backed up, so nothing was migrated. Fix it and run again, or run with \
             `--no-backup` (such a placement is then migrated as it is, or left behind)",
            problems.join("; ")
        )
    });
    Ok((found, oldest, refusal))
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

/// Cách quay về: `rollback --to` (giữ dữ liệu ghi sau khi nâng) hay khôi phục bản sao lưu; không có bản sao lưu
/// (`--no-backup`) thì nhắc đường lui riêng của người vận hành.
fn rollback_plan(report: &Report) -> Vec<String> {
    let from = report.from.as_deref();
    let backup = report.backup.as_deref();
    let mut steps = Vec::new();
    // Cài mới (không có bản trước): không có gì để quay về.
    if from.is_none() && backup.is_none() {
        return steps;
    }
    if let Some(from) = from {
        steps.push(format!(
            "Stop every server, then with THIS binary run `autoxide rollback --to {from} --dry-run`, then \
             `autoxide rollback --to {from} --yes`, and start the servers of {from}."
        ));
    }
    // Chạy lại: bản sao lưu của lần chạy đầu (trước khi nâng) là đường lui; bản của lần này có database chính đã ở bản mới.
    if report.continues_earlier && report.earlier_backup.is_none() {
        steps.push(
            "No backup from before this upgrade is on record (its first run took none, or the record of that run \
             cannot be read); a backup this run took holds the main database already upgraded, so the earlier \
             release cannot restore it: go back with `rollback --to` above, or your own backup from before the \
             upgrade."
                .to_owned(),
        );
        return steps;
    }
    match (report.earlier_backup.as_deref(), backup) {
        (Some(earlier), _) => steps.push(format!(
            "Or restore the backup the first run of this upgrade took before it migrated anything ({earlier}) \
             into new, empty databases with the binary of the earlier release (`autoxide restore`, \
             docs/OPERATIONS.md, \"Restoring, step by step\")."
        )),
        (None, Some(backup)) => steps.push(format!(
            "Or restore the backup into new, empty databases with the binary of the earlier release: \
             `autoxide restore {backup}` (and `--placement <name>` for each tenant database)."
        )),
        (None, None) if !report.recent_backups.is_empty() => steps.push(
            "Or restore the scheduled backups listed in `recent_backups` (taken before the upgrade, kept for 30 \
             days whatever AUTOXIDE_BACKUP_KEEP says) into new, empty databases with the binary of the earlier \
             release: copy each `storage_prefix` folder out of the file storage, then `autoxide restore <directory>` (and `--placement <name>` for each tenant \
             database); see docs/OPERATIONS.md, \"Restoring, step by step\"."
                .to_owned(),
        ),
        (None, None) => steps.push(
            "No backup was taken by this command: if `rollback --to` refuses (a migration that cannot be \
             reverted), go back with your own backup or point-in-time recovery of every database, taken before \
             the upgrade."
                .to_owned(),
        ),
    }
    steps
}

fn render(report: &Report) -> String {
    let mut out = String::new();
    let from = report.from.as_deref().unwrap_or("a new install");
    match report.outcome {
        Outcome::Refused => {
            out.push_str(&format!(
                "Upgrade refused, nothing was changed: {}\n",
                report.message.as_deref().unwrap_or("")
            ));
            return out;
        }
        Outcome::UpToDate => {
            out.push_str(&format!("Already up to date ({}): nothing to migrate.\n", report.to));
            return out;
        }
        _ => {}
    }
    out.push_str(&format!("Upgrade from {from} to {}\n", report.to));
    if let Some(backup) = &report.backup {
        out.push_str(&format!("Backup: {backup}\n"));
    }
    for entry in &report.databases {
        let done = match report.outcome {
            Outcome::Planned => format!("{} migration(s) to apply", entry.pending),
            _ => format!("{} migration(s) applied", entry.applied),
        };
        match &entry.error {
            Some(error) => out.push_str(&format!("  {}: FAILED: {error}\n", entry.name)),
            None => out.push_str(&format!("  {}: {done}\n", entry.name)),
        }
    }
    match report.outcome {
        Outcome::Planned => {
            if let Some(message) = &report.message {
                out.push_str(&format!("Warning: {message}\n"));
            }
            out.push_str("Dry run: nothing was changed.\n");
        }
        Outcome::Done => {
            out.push_str("Done.\n");
            // Cảnh báo (vd không ghim được bản sao lưu định kỳ) — không đổi kết quả.
            if let Some(message) = &report.message {
                out.push_str(&format!("Warning: {message}\n"));
            }
        }
        Outcome::Partial => {
            if let Some(message) = &report.message {
                out.push_str(&format!("{message}\n"));
            }
            out.push_str(
                "The main database is upgraded; the tenant databases not migrated are left behind (their \
                 tenants get 503 tenant_maintenance). Fix the cause and run `autoxide upgrade` again: what is \
                 applied is skipped.\n",
            );
        }
        Outcome::Failed => out.push_str(&format!(
            "The main database could not be upgraded: {}\nFix the cause and run `autoxide upgrade` again.\n",
            report.message.as_deref().unwrap_or("")
        )),
        Outcome::UpToDate | Outcome::Refused => {}
    }
    for path in &report.pruned_backups {
        out.push_str(&format!("Removed old backup: {path}\n"));
    }
    if !report.doctor_failed.is_empty() {
        out.push_str("Checks of `autoxide doctor` that fail after the upgrade:\n");
        for check in &report.doctor_failed {
            out.push_str(&format!("  {}: {}\n", check.name, check.message));
        }
    }
    if !report.rollback.is_empty() {
        out.push_str("To go back:\n");
        for step in &report.rollback {
            out.push_str(&format!("  - {step}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests;
