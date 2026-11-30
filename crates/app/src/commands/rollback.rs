//! Lệnh `autoxide rollback --to X.Y.Z` (bước 71 G3, D-20261126-upgrade-rollback): lùi database chính và mọi placement
//! về đúng các migration của bản X.Y.Z, để binary X.Y.Z chạy lại được.
//!
//! - Chạy bằng binary MỚI: chỉ nó có `down` của các migration mới.
//! - Tập migration của bản X.Y.Z lấy từ bảng nhúng trong binary (`releases.rs`); mọi migration đã áp dụng mà không có
//!   trong bản đó bị gỡ, mới nhất trước.
//! - `--dry-run` chỉ in kế hoạch: từng database, migration sẽ gỡ, bảng / cột sẽ mất kèm số dòng. Chạy thật mà có dữ
//!   liệu mất thì cần `--accept-data-loss`; luôn cần `--yes` (xác nhận mọi máy chủ bản hiện tại đã dừng: chưa có sổ
//!   tiến trình để tự kiểm).
//! - Giữ khoá chính rồi khoá placement (D-20261126-placement-migration-exclusive); ghi một lượt `rollback` trong
//!   `kernel_migration_runs`. Placement trước, database chính sau cùng (ngược thứ tự nâng); placement nào hỏng thì
//!   database chính không bị lùi.

use std::process::ExitCode;

use autoxide_kernel::database::Database;
use std::time::Duration;

use autoxide_kernel::migration::{DryRunLimits, MigrationLock, Migrator, RollbackPlan};
use autoxide_kernel::tenancy::{DatabaseRegistry, MAIN_PLACEMENT, PlacementId, Placements};

use super::{EXIT_FAILURE, report_failure, report_invalid_configuration, run_with_observability};
use crate::releases::{MigrationReleases, compare};
use crate::settings;
use crate::startup::LOCK_WAIT;

#[derive(Debug, Clone, clap::Args)]
pub struct Arguments {
    /// The release to go back to, e.g. `0.19.0`. Run this command with the binary of the CURRENT release: only it
    /// knows how to revert its own migrations.
    #[arg(long)]
    to: String,
    /// Only show what would be reverted, per database, and the tables and columns that would be dropped with
    /// how many rows they hold. Changes nothing. On PostgreSQL it runs the reverts inside a transaction that is
    /// rolled back, holding locks on the tables it changes for that time (see `--lock-timeout-seconds`).
    #[arg(long)]
    dry_run: bool,
    /// Go on although the rollback drops tables or columns that hold data (see `--dry-run`).
    #[arg(long)]
    accept_data_loss: bool,
    /// Confirm that every server and worker of the current release is stopped.
    #[arg(long)]
    yes: bool,
    /// Also revert the migrations of modules the release table does not track (modules this binary adds with
    /// `.module(…)`): without it they are left as they are.
    #[arg(long)]
    revert_untracked: bool,
    /// PostgreSQL: how long the dry run waits for a table another session uses before it gives up (at least 1:
    /// on PostgreSQL 0 would mean waiting forever).
    #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u64).range(1..))]
    lock_timeout_seconds: u64,
    /// PostgreSQL: longest run of one statement of the dry run (at least 1).
    #[arg(long, default_value_t = 60, value_parser = clap::value_parser!(u64).range(1..))]
    statement_timeout_seconds: u64,
}

pub fn run(arguments: &Arguments) -> ExitCode {
    let settings = match settings::load() {
        Ok(settings) => settings,
        Err(errors) => return report_invalid_configuration(&errors),
    };
    let arguments = arguments.clone();
    let config = settings.config.clone();
    let outcome = run_with_observability(&config, async move {
        let releases = MigrationReleases::embedded()?;
        let migrator = settings.modules.migrator().map_err(|error| error.to_string())?;
        let mut main_lock = MigrationLock::acquire(&settings.config.database, LOCK_WAIT)
            .await
            .map_err(|error| error.to_string())?;
        let database = Database::connect(&settings.config.database)
            .await
            .map_err(|error| error.to_string())?;
        let registry = DatabaseRegistry::new(
            database.clone(),
            settings.config.database.clone(),
            settings.config.tenancy.clone(),
        );
        let outcome = match settings.modules.placements(&registry) {
            Ok(placements) => {
                let migrator = migrator.keyed_on(&database);
                let context = Context {
                    releases: &releases,
                    migrator: &migrator,
                    registry: &registry,
                    placements: &placements,
                };
                execute(&arguments, &context, &mut main_lock).await
            }
            Err(error) => Err(error.to_string()),
        };
        let closed = database.close().await.map_err(|error| format!("database: {error}"));
        if let Err(error) = main_lock.release().await {
            tracing::warn!(error = %error, "cannot release the migration lock");
        }
        let outcome = outcome?;
        closed?;
        Ok(outcome)
    });
    match outcome {
        Ok(Outcome { output, failed }) => {
            print!("{output}");
            if failed { ExitCode::from(EXIT_FAILURE) } else { ExitCode::SUCCESS }
        }
        Err(error) => report_failure(&error),
    }
}

/// Phần in ra stdout; `failed`: có database lùi hỏng (mã thoát 1).
pub(crate) struct Outcome {
    pub(crate) output: String,
    pub(crate) failed: bool,
}

/// Những thứ lệnh dùng (gom lại để hàm không nhận quá nhiều tham số).
pub(crate) struct Context<'a> {
    pub(crate) releases: &'a MigrationReleases,
    pub(crate) migrator: &'a Migrator,
    pub(crate) registry: &'a DatabaseRegistry,
    pub(crate) placements: &'a Placements,
}

/// Migration đầu tiên của phần đa khách: bản đích chưa có nó thì không biết placement là gì.
const TENANCY: (&str, &str) = ("kernel", "m0003_create_tenancy");
/// Migration thêm cột `kind` của `kernel_migration_runs`: bản đích còn giữ nó thì ghi kết thúc lượt sau cùng được.
const RUN_KIND: (&str, &str) = ("kernel", "m0043_migration_run_kind");

/// Mọi việc sau khi đã giữ khoá chính (`main_lock`): kiểm bản đích, lấy khoá placement, lập kế hoạch, lùi.
pub(crate) async fn execute(
    arguments: &Arguments,
    context: &Context<'_>,
    main_lock: &mut MigrationLock,
) -> Result<Outcome, String> {
    let current = env!("CARGO_PKG_VERSION");
    let target = arguments.to.trim_start_matches('v');
    if !context.releases.knows(target) {
        return Err(format!(
            "`{target}` is not a release this binary knows; known releases: {}",
            context.releases.releases().join(", ")
        ));
    }
    if compare(target, current) == std::cmp::Ordering::Greater {
        return Err(format!(
            "`{target}` is newer than this binary ({current}); run the binary of `{target}` instead"
        ));
    }
    let describe = |error: autoxide_kernel::error::Error| super::describe_error(&error);
    let mut lock = context.placements.lock(LOCK_WAIT).await.map_err(describe)?;
    let outcome = rollback_locked(arguments, context, target, &mut lock, main_lock).await;
    if let Err(error) = lock.release().await {
        tracing::warn!(error = %error, "cannot release the migration lock");
    }
    outcome
}

async fn rollback_locked(
    arguments: &Arguments,
    context: &Context<'_>,
    target: &str,
    lock: &mut MigrationLock,
    main_lock: &mut MigrationLock,
) -> Result<Outcome, String> {
    let describe = |error: autoxide_kernel::error::Error| super::describe_error(&error);
    let releases = context.releases;
    let keep = |module: &str, name: &str| {
        (!releases.tracks_module(module) && !arguments.revert_untracked)
            || releases.in_release(target, module, name)
    };
    // Placement trước (theo tên), database chính sau cùng.
    let mut placements: Vec<(String, Database)> = Vec::new();
    for found in context.placements.list().await.map_err(describe)? {
        if found.id == MAIN_PLACEMENT.as_uuid() {
            continue;
        }
        let database = context
            .registry
            .placement_database(PlacementId::from_uuid(found.id))
            .await
            .map_err(describe)?;
        placements.push((found.name, database));
    }
    if !placements.is_empty()
        && releases.tracks_module(TENANCY.0)
        && !releases.in_release(target, TENANCY.0, TENANCY.1)
    {
        return Err(format!(
            "`{target}` has no tenant databases (placements), and this installation has some; it cannot go back that far"
        ));
    }
    let main = context.registry.control().clone();
    let mut limits = DryRunLimits::new(
        Duration::from_secs(arguments.lock_timeout_seconds),
        Duration::from_secs(arguments.statement_timeout_seconds),
    );
    if arguments.yes && !arguments.dry_run {
        // Máy chủ đã dừng (`--yes`): SQLite đo thẳng, không chép lại database.
        limits = limits.with_servers_stopped();
    }

    let mut plans: Vec<(String, RollbackPlan)> = Vec::new();
    for (name, database) in
        placements.iter().chain(std::iter::once(&("main".to_owned(), main.clone())))
    {
        let plan = context
            .migrator
            .rollback_plan(database, &keep, limits)
            .await
            .map_err(|error| format!("{name}: {error}"))?;
        plans.push((name.clone(), plan));
    }
    let mut output = render_plans(target, &plans);
    let untracked = untracked_modules(context.migrator, releases);
    if !untracked.is_empty() {
        let verb = if arguments.revert_untracked {
            "reverted too (--revert-untracked)"
        } else {
            "left as is"
        };
        output.push_str(&format!(
            "Modules not tracked by the release table, {verb}: {}\n",
            untracked.join(", ")
        ));
    }
    if plans.iter().all(|(_, plan)| plan.steps.is_empty()) {
        output
            .push_str(&format!("Nothing to roll back: every database already matches {target}.\n"));
        return Ok(Outcome { output, failed: false });
    }
    if arguments.dry_run {
        output.push_str("Dry run: nothing was changed.\n");
        return Ok(Outcome { output, failed: false });
    }
    let lost: u64 = plans.iter().map(|(_, plan)| plan.lost_rows()).sum();
    if lost > 0 && !arguments.accept_data_loss {
        return Err(format!(
            "{output}The rollback drops data ({lost} row(s) or value(s) above). Take a backup first \
             (`autoxide backup`), then run again with `--accept-data-loss`."
        ));
    }
    // Bước không đo được: chưa biết mất gì, và chạy thử không xác minh được chúng chạy xong — cũng đòi xác nhận.
    let unmeasured: usize = plans.iter().map(|(_, plan)| plan.unmeasured.len()).sum();
    if unmeasured > 0 && !arguments.accept_data_loss {
        return Err(format!(
            "{output}The dry run could not check {unmeasured} step(s) marked \"Not measured\" above: how much \
             data they drop is unknown, and the rollback may stop partway through them (what is reverted stays \
             reverted). Take a backup first (`autoxide backup`), then run again with `--accept-data-loss`."
        ));
    }
    if !arguments.yes {
        return Err(format!(
            "{output}Stop every server and worker of the current release, then run again with `--yes`."
        ));
    }

    let current = env!("CARGO_PKG_VERSION");
    // Sổ lượt cần các cột của m0043 trên database chính. Lần lùi trước đã gỡ m0043 rồi dừng giữa chừng (vd một `down` cũ
    // từ chối): không ghi lượt lần này, vẫn lùi (khoá migration vẫn loại trừ mọi lượt khác).
    let ledger = context
        .migrator
        .status(&main)
        .await
        .map_err(|error| format!("main: {error}"))?
        .iter()
        .any(|state| state.module == RUN_KIND.0 && state.name == RUN_KIND.1 && state.applied);
    let run = if ledger {
        Some(context.placements.begin_rollback_run(lock, current, target).await.map_err(describe)?)
    } else {
        output.push_str(
            "The main database no longer has the migration-run ledger (an earlier rollback removed it): this \
             rollback is not recorded as a run.\n",
        );
        None
    };
    let finish = async |error: Option<String>| -> Result<(), String> {
        match run {
            Some(run) => context.placements.finish_run(run, error).await.map_err(describe),
            None => Ok(()),
        }
    };
    let mut failures = Vec::new();
    for (name, database) in &placements {
        if let Err(error) = lock.verify().await {
            failures.push(error.to_string());
            break;
        }
        // `migrating` trong lúc lùi: khách nhận 503 thay vì lỗi SQL; tiến trình chết thì lượt sau đặt `behind`.
        context.placements.mark_rollback(lock, name, false).await.map_err(describe)?;
        let reverted = context.migrator.rollback(database, &keep).await;
        context.placements.mark_rollback(lock, name, true).await.map_err(describe)?;
        match reverted {
            Ok(reverted) => output.push_str(&format!("{name}: reverted {}\n", reverted.len())),
            Err(error) => failures.push(format!("{name}: {error}")),
        }
    }
    // Bản đích còn cột `kind` của bảng lượt thì ghi kết thúc lượt sau khi lùi database chính; không thì phải ghi
    // TRƯỚC (lùi database chính bỏ chính các cột đó), và lỗi của database chính chỉ in ra, không vào lượt.
    let finish_last = releases.in_release(target, RUN_KIND.0, RUN_KIND.1);
    if !failures.is_empty() {
        let error = failures.join("\n");
        finish(Some(error.clone())).await?;
        output.push_str(&format!(
            "{error}\nThe main database was NOT rolled back: fix the failure and run again (what is reverted \
             stays reverted).\n"
        ));
        return Ok(Outcome { output, failed: true });
    }
    if !finish_last {
        finish(None).await?;
    }
    let main_outcome = match main_lock.verify().await {
        Ok(()) => context.migrator.rollback(&main, &keep).await.map_err(|error| error.to_string()),
        Err(error) => Err(error.to_string()),
    };
    if finish_last {
        let error = main_outcome.as_ref().err().map(|error| format!("main: {error}"));
        finish(error).await?;
    }
    match main_outcome {
        Ok(reverted) => output.push_str(&format!("main: reverted {}\n", reverted.len())),
        Err(error) => {
            output.push_str(&format!("main: {error}\n"));
            return Ok(Outcome { output, failed: true });
        }
    }
    output.push_str(&format!("Rolled back to {target}: start the servers of {target} now.\n"));
    Ok(Outcome { output, failed: false })
}

/// Module của binary mà bảng phiên bản không ghi (module ghép từ ngoài).
fn untracked_modules(migrator: &Migrator, releases: &MigrationReleases) -> Vec<String> {
    let mut modules: Vec<String> = migrator
        .names()
        .into_iter()
        .filter_map(|name| name.split_once('/').map(|(module, _)| module.to_owned()))
        .filter(|module| !releases.tracks_module(module))
        .collect();
    modules.dedup();
    modules
}

fn render_plans(target: &str, plans: &[(String, RollbackPlan)]) -> String {
    let mut output = format!("Rollback to {target}:\n");
    for (name, plan) in plans {
        output.push_str(&format!("== {name} ==\n"));
        if plan.steps.is_empty() {
            output.push_str("Nothing to revert.\n");
            continue;
        }
        for step in &plan.steps {
            let kind = if step.upgrade { " (data upgrade)" } else { "" };
            output.push_str(&format!("Revert {}/{}{kind}\n", step.module, step.name));
        }
        for lost in &plan.data_loss {
            let line = match (&lost.column, lost.dropped) {
                (None, true) => format!("Drops table {} ({} row(s))\n", lost.table, lost.rows),
                (None, false) => format!("Deletes {} row(s) of table {}\n", lost.rows, lost.table),
                (Some(column), _) => {
                    format!("Drops column {}.{column} ({} value(s))\n", lost.table, lost.rows)
                }
            };
            output.push_str(&line);
        }
        for step in &plan.unmeasured {
            output.push_str(&format!(
                "Not measured: {}/{} (the dry run cannot check it: it needs a data upgrade of `{}` reverted \
                 first, which only the real rollback runs; data it drops is unknown)\n",
                step.module, step.name, step.module
            ));
        }
    }
    output
}

#[cfg(test)]
mod tests;
