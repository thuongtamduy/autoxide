//! Lệnh `autoxide rollback --to X.Y.Z`: lùi database về đúng các migration của bản X.Y.Z, để binary X.Y.Z chạy lại
//! được.
//!
//! - Chạy bằng binary MỚI: chỉ nó có `down` của các migration mới.
//! - Tập migration của bản X.Y.Z lấy từ bảng nhúng trong binary (`releases.rs`); mọi migration đã áp dụng mà không có
//!   trong bản đó bị gỡ, mới nhất trước.
//! - `--dry-run` chỉ in kế hoạch: migration sẽ gỡ, bảng / cột sẽ mất kèm số dòng. Chạy thật mà có dữ liệu mất thì cần
//!   `--accept-data-loss`; luôn cần `--yes` (xác nhận mọi máy chủ bản hiện tại đã dừng: chưa có sổ tiến trình để tự
//!   kiểm).
//! - Giữ khoá migration suốt lượt, kiểm lại nó ngay trước khi lùi. Hỏng giữa chừng: phần đã lùi giữ nguyên, chạy lại
//!   làm tiếp.

use std::process::ExitCode;
use std::time::Duration;

use autoxide_host::migration::{
    DryRunLimits, MigrationLock, RollbackPlan, rollback, rollback_plan,
};
use autoxide_kernel::database::Database;
use autoxide_kernel::unstable::migration::Migrator;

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
    /// Only show what would be reverted, and the tables and columns that would be dropped with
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
        let mut lock = MigrationLock::acquire(&settings.config.database, LOCK_WAIT)
            .await
            .map_err(|error| error.to_string())?;
        let database = Database::connect(&settings.config.database)
            .await
            .map_err(|error| error.to_string())?;
        let context = Context { releases: &releases, migrator: &migrator, database: &database };
        let outcome = execute(&arguments, &context, &mut lock).await;
        let closed = database.close().await.map_err(|error| format!("database: {error}"));
        if let Err(error) = lock.release().await {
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

/// Phần in ra stdout; `failed`: lùi hỏng (mã thoát 1).
pub(crate) struct Outcome {
    pub(crate) output: String,
    pub(crate) failed: bool,
}

/// Những thứ lệnh dùng (gom lại để hàm không nhận quá nhiều tham số).
pub(crate) struct Context<'a> {
    pub(crate) releases: &'a MigrationReleases,
    pub(crate) migrator: &'a Migrator,
    pub(crate) database: &'a Database,
}

/// Mọi việc sau khi đã giữ khoá migration (`lock`): kiểm bản đích, lập kế hoạch, lùi.
pub(crate) async fn execute(
    arguments: &Arguments,
    context: &Context<'_>,
    lock: &mut MigrationLock,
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
    let releases = context.releases;
    let keep = |module: &str, name: &str| {
        (!releases.tracks_module(module) && !arguments.revert_untracked)
            || releases.in_release(target, module, name)
    };
    let mut limits = DryRunLimits::new(
        Duration::from_secs(arguments.lock_timeout_seconds),
        Duration::from_secs(arguments.statement_timeout_seconds),
    );
    if arguments.yes && !arguments.dry_run {
        // Máy chủ đã dừng (`--yes`): SQLite đo thẳng, không chép lại database.
        limits = limits.with_servers_stopped();
    }

    let plan = rollback_plan(context.migrator, context.database, &keep, limits)
        .await
        .map_err(|error| error.to_string())?;
    let mut output = render_plan(target, &plan);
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
    if plan.steps.is_empty() {
        output.push_str(&format!("Nothing to roll back: the database already matches {target}.\n"));
        return Ok(Outcome { output, failed: false });
    }
    if arguments.dry_run {
        output.push_str("Dry run: nothing was changed.\n");
        return Ok(Outcome { output, failed: false });
    }
    let lost = plan.lost_rows();
    if lost > 0 && !arguments.accept_data_loss {
        return Err(format!(
            "{output}The rollback drops data ({lost} row(s) or value(s) above). Take a backup first \
             (`{program} backup`), then run again with `--accept-data-loss`.",
            program = autoxide_kernel::program::name()
        ));
    }
    // Bước không đo được: chưa biết mất gì, và chạy thử không xác minh được chúng chạy xong — cũng đòi xác nhận.
    let unmeasured = plan.unmeasured.len();
    if unmeasured > 0 && !arguments.accept_data_loss {
        return Err(format!(
            "{output}The dry run could not check {unmeasured} step(s) marked \"Not measured\" above: how much \
             data they drop is unknown, and the rollback may stop partway through them (what is reverted stays \
             reverted). Take a backup first (`{program} backup`), then run again with `--accept-data-loss`.",
            program = autoxide_kernel::program::name()
        ));
    }
    if !arguments.yes {
        return Err(format!(
            "{output}Stop every server and worker of the current release, then run again with `--yes`."
        ));
    }

    // Chạy thử có thể lâu: khoá mất giữa chừng (Postgres cắt kết nối giữ khoá) thì một máy chủ có thể đang migrate.
    let reverted = match lock.verify().await {
        Ok(()) => rollback(context.migrator, context.database, &keep)
            .await
            .map_err(|error| error.to_string()),
        Err(error) => Err(error.to_string()),
    };
    match reverted {
        Ok(reverted) => {
            output.push_str(&format!("Reverted {} migration(s).\n", reverted.len()));
        }
        Err(error) => {
            output.push_str(&format!(
                "{error}\nThe rollback is NOT finished: fix the failure and run again (what is reverted stays \
                 reverted).\n"
            ));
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

fn render_plan(target: &str, plan: &RollbackPlan) -> String {
    let mut output = format!("Rollback to {target}:\n");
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
            "Not measured: {}/{} (the dry run cannot check it: it needs a data upgrade of `{}` reverted first, \
             which only the real rollback runs; data it drops is unknown)\n",
            step.module, step.name, step.module
        ));
    }
    output
}

#[cfg(test)]
mod tests;
