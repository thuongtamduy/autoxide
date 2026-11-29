//! Lệnh `autoxide upgrade` (bước 71 G3, D-20261126-upgrade-rollback mục 4, D-20261128-upgrade-command): nâng database
//! chính và mọi placement lên bản của binary này trong một lệnh.
//!
//! 1. Giữ khoá migration chính (như `migrate up`), đọc trạng thái database chính. Database mới hơn binary: từ chối
//!    (`kernel.database_newer`).
//! 2. Đoán bản đang cài từ bảng phát hành nhúng (`releases.rs`), kiểm bảng tương thích (`compatibility.rs`): bản quá
//!    cũ hay còn bước tay chưa `--confirm` thì từ chối, không đổi gì.
//! 3. Đếm migration chờ của database chính và mọi placement; `--dry-run` dừng ở đây. Không có gì chờ: xong.
//! 4. Sao lưu mọi nơi đặt dữ liệu kèm kho file (`autoxide backup`, `--all` ở chế độ `multi`) — BÊN TRONG lệnh, trước
//!    migration đầu tiên. Không sao lưu được thì dừng, trừ khi có `--no-backup`. Cài mới (chưa có migration nào) thì
//!    không có gì để sao lưu.
//! 5. Migrate database chính rồi từng placement (`Placements::up_all_report`): placement hỏng không chặn các
//!    placement khác. Chạy lại thì làm tiếp phần còn lại.
//! 6. Thả khoá, chạy lại các bước kiểm của `doctor`, in báo cáo (chữ hay `--json`) kèm đường quay về.
//!
//! Mã thoát: 0 xong (hay không có gì làm), 1 hỏng hay bị từ chối, 2 cấu hình sai, 3 xong trừ vài placement.

use std::path::PathBuf;
use std::process::ExitCode;

use autoxide_kernel::database::Database;
use autoxide_kernel::migration::{MigrationLock, Migrator};
use autoxide_kernel::tenancy::{
    DatabaseRegistry, MAIN_PLACEMENT, PlacementId, Placements, TenancyMode,
};
use serde::Serialize;

use super::{EXIT_FAILURE, report_failure, report_invalid_configuration, run_with_observability};
use crate::compatibility::{self, MANUAL_STEPS};
use crate::releases::{Installed, MigrationReleases};
use crate::settings::{self, Settings};
use crate::startup::LOCK_WAIT;

/// Mã thoát khi database chính đã nâng mà vài placement hỏng.
pub const EXIT_PARTIAL: u8 = 3;

#[derive(Debug, Clone, Default, clap::Args)]
pub struct Arguments {
    /// Directory for the backup taken before the first migration; created when missing, must be
    /// empty. Default: `backups/upgrade-<from>-to-<to>-<time>` in the current directory (inside a
    /// container, mount it on a volume).
    #[arg(long, conflicts_with = "no_backup")]
    backup_dir: Option<PathBuf>,
    /// Upgrade without a backup: only when you have another way back (a point-in-time recovery
    /// of the database, a snapshot of the volume).
    #[arg(long)]
    no_backup: bool,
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
    /// `main` trước, rồi từng placement theo tên.
    pub(crate) databases: Vec<DatabaseReport>,
    /// Bước kiểm của `doctor` hỏng sau khi nâng.
    pub(crate) doctor_failed: Vec<Check>,
    /// Cách quay về bản trước, từng bước.
    pub(crate) rollback: Vec<String>,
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
            databases: Vec::new(),
            doctor_failed: Vec::new(),
            rollback: Vec::new(),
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
    let releases = MigrationReleases::embedded()?;
    let migrator = settings.modules.migrator().map_err(|error| error.to_string())?;
    let main_lock = MigrationLock::acquire(&settings.config.database, LOCK_WAIT)
        .await
        .map_err(|error| error.to_string())?;
    let database =
        Database::connect(&settings.config.database).await.map_err(|error| error.to_string())?;
    let registry = DatabaseRegistry::new(
        database.clone(),
        settings.config.database.clone(),
        settings.config.tenancy.clone(),
    );
    let outcome = match settings.modules.placements(&registry) {
        Ok(placements) => {
            let context = Context {
                releases: &releases,
                migrator: &migrator.keyed_on(&database),
                database: &database,
                registry: &registry,
                placements: &placements,
                multi: registry.mode() == TenancyMode::Multi,
            };
            locked(arguments, &context, &main_lock, &reload).await
        }
        Err(error) => Err(error.to_string()),
    };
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
    releases: &'a MigrationReleases,
    migrator: &'a Migrator,
    database: &'a Database,
    registry: &'a DatabaseRegistry,
    placements: &'a Placements,
    multi: bool,
}

/// Mọi việc dưới khoá migration chính.
async fn locked(
    arguments: &Arguments,
    context: &Context<'_>,
    main_lock: &MigrationLock,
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
        compatibility::check(&installed, current, MANUAL_STEPS, &arguments.confirm)
    {
        return Ok(Report::refused(from, message));
    }

    let mut report = Report::new(Outcome::Planned, from.clone());
    report.databases.push(DatabaseReport {
        name: "main".to_owned(),
        pending: states.iter().filter(|state| !state.applied).count(),
        applied: 0,
        error: None,
    });
    // Placement chỉ có ở chế độ `multi`, và sổ placement chỉ có khi database chính đã có bảng của kernel.
    if context.multi && installed != Installed::Fresh {
        let (placements, refusal) = plan_placements(context, arguments.no_backup).await?;
        report.databases.extend(placements);
        if let Some(message) = refusal {
            return Ok(Report { outcome: Outcome::Refused, message: Some(message), ..report });
        }
    }
    if arguments.dry_run {
        return Ok(report);
    }
    if !report.databases.iter().any(|entry| entry.pending > 0 || entry.error.is_some()) {
        report.outcome = Outcome::UpToDate;
        return Ok(report);
    }

    if !arguments.no_backup && installed != Installed::Fresh {
        let directory =
            arguments.backup_dir.clone().unwrap_or_else(|| default_backup_dir(from.as_deref()));
        let directory = std::path::absolute(&directory).unwrap_or(directory);
        if let Err(error) =
            super::backup::run_backup(reload()?, directory.clone(), context.multi).await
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

    // Database chính trước, riêng: biết chắc nó đã nâng hay chưa, dù phần placement hỏng sau đó.
    match context.migrator.up(context.database).await {
        Ok(applied) => report.databases[0].applied = applied.len(),
        Err(error) => {
            // Mỗi migration chạy trong transaction riêng: các migration trước cái hỏng đã áp dụng, nên vẫn cần đường lui.
            report.outcome = Outcome::Failed;
            report.message = Some(clean(&error.to_string()));
            report.rollback = rollback_plan(from.as_deref(), report.backup.as_deref());
            return Ok(report);
        }
    }
    // Rồi mọi placement (`main` không còn gì: bỏ qua phần của nó trong báo cáo của `up_all_report`).
    report.outcome = Outcome::Done;
    match context.placements.up_all_report(main_lock).await {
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
            report.message = Some(format!(
                "the main database is upgraded, but the tenant databases could not be migrated: {}",
                clean(&super::describe_error(&error))
            ));
        }
    }
    report.rollback = rollback_plan(from.as_deref(), report.backup.as_deref());
    Ok(report)
}

/// Migration chờ của từng placement, chỉ đọc (không đổi `schema_state` như `Placements::check`: máy chủ bản cũ đang chạy
/// thì khách vẫn được phục vụ khi xem trước). Trả kèm lý do từ chối:
/// - placement đã được bản mới hơn migrate: như database chính;
/// - có sao lưu mà placement không đọc được, hay trống: không sao lưu được thì không nâng. Trống lúc nâng cấp thường là
///   địa chỉ sai hay volume chưa gắn — placement mới đã được bản cũ migrate lúc thêm.
async fn plan_placements(
    context: &Context<'_>,
    no_backup: bool,
) -> Result<(Vec<DatabaseReport>, Option<String>), String> {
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
    Ok((found, refusal))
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
fn rollback_plan(from: Option<&str>, backup: Option<&str>) -> Vec<String> {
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
    match backup {
        Some(backup) => steps.push(format!(
            "Or restore the backup into new, empty databases with the binary of the earlier release: \
             `autoxide restore {backup}` (and `--placement <name>` for each tenant database)."
        )),
        None => steps.push(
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
        Outcome::Planned => out.push_str("Dry run: nothing was changed.\n"),
        Outcome::Done => out.push_str("Done.\n"),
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
