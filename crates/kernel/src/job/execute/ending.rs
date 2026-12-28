//! The end of jobs: the dead-letter queue with the runner's [`JobHandler::gave_up`] hook and the tracking row, the
//! frequent pass that moves jobs whose last attempt never recorded a result there, the hourly cleanup of one job table.

use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;

use crate::time::Timestamp;
use futures_util::FutureExt as _;
use jiff::SignedDuration;
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, Query};
use uuid::Uuid;

use crate::database::Database;
use crate::error::Error;
use crate::job::each_tenant::runner_key;
use crate::job::{ClaimedJob, JobContext, JobHandler, Sweeps, table_name};
use crate::tenancy::{DatabaseRegistry, NO_TENANT, PlacementId, TenantStatus};

/// Keep finished jobs this long and then delete them.
pub(in crate::job) const KEEP_COMPLETED: SignedDuration = SignedDuration::from_hours(24 * 7);
/// Keep jobs in the dead-letter queue this long (for operators to look at and re-run), then delete them.
pub(in crate::job) const KEEP_FAILED: SignedDuration = SignedDuration::from_hours(24 * 90);

/// The handlers a job needs once it is over: the database registry (to find the job's tenant), the runner per kind
/// (for [`JobHandler::gave_up`]) and the cross-tenant reasons of each module.
#[derive(Clone, Copy)]
pub(in crate::job) struct Ending<'a> {
    pub(in crate::job) registry: &'a DatabaseRegistry,
    pub(in crate::job) handlers: &'a HashMap<&'static str, Arc<dyn JobHandler>>,
    pub(in crate::job) sweeps: &'a HashMap<&'static str, Sweeps>,
}

/// The runner's [`JobHandler::gave_up`] has this long; past it, it is dropped (and logged).
const GAVE_UP_LIMIT: Duration = Duration::from_secs(60);

/// A job in the dead-letter queue stays held this long for its ending ([`failed_for_good`]): the hook's time, and as much
/// again to record the end. Still held past that, its process stopped midway and another worker ends it.
pub(super) const ENDING_HOLD: SignedDuration = SignedDuration::from_secs(120);

/// At most this many jobs go to the dead-letter queue per pass over one table (the rest wait for the next pass): the
/// pass runs on the worker's claiming loop.
const DEAD_PER_CLEANUP: u64 = 100;

/// What the dead-letter queue records for a job whose worker stopped during the last attempt.
const STOPPED_MID_RUN: &str = "the worker stopped during the last attempt (crash or restart)";

/// Cleans up the job table of `module` on `database`: deletes jobs completed more than [`KEEP_COMPLETED`] ago and
/// jobs in the dead-letter queue for more than [`KEEP_FAILED`]. `long_schedules`: the module's schedules (name,
/// period) whose period is longer than [`KEEP_COMPLETED`] - their job of the current period is kept until the period
/// ends, its `unique_key` being what stops another worker from queueing the period again.
pub(in crate::job) async fn cleanup_table(
    database: &Database,
    module: &str,
    long_schedules: &[(&'static str, SignedDuration)],
) -> Result<(), Error> {
    let now = Timestamp::now();
    let mut expired =
        Condition::any().add(Expr::col(Alias::new("completed_at")).lt(now - KEEP_COMPLETED)).add(
            Condition::all()
                .add(Expr::col(Alias::new("completed_at")).is_null())
                .add(Expr::col(Alias::new("failed_at")).lt(now - KEEP_FAILED)),
        );
    // Lịch chu kỳ dài hơn hạn lưu: job của chu kỳ hiện tại (đưa vào trong vòng một chu kỳ) giữ tới hết chu kỳ — xoá sớm
    // thì worker khởi động lại (chưa nhớ chu kỳ nào đã đưa vào) chèn lại được khoá `schedule:…` và chạy chu kỳ đó lần hai.
    for (name, every) in long_schedules {
        // Khoá của lịch: `schedule:<tên>:<số khoảng>` (`_` trong tên khớp mọi ký tự của `LIKE`: giữ thừa thì vô hại).
        expired = Condition::all().add(expired).add(
            Condition::all()
                .add(Expr::col(Alias::new("unique_key")).like(format!("schedule:{name}:%")))
                .add(Expr::col(Alias::new("created_at")).gt(now - *every))
                .not(),
        );
    }
    // Theo lô, mỗi lô tự commit: lần dọn đầu sau khi máy nghỉ lâu không giữ người ghi duy nhất của SQLite.
    let deleted =
        crate::db::delete_in_batches(database.write(), &table_name(module), &["id"], expired)
            .await?;
    if deleted > 0 {
        // Dead-letter quá hạn bị xoá cùng job đã xong: ghi lại để còn dấu vết trong log.
        tracing::info!(module, deleted, "finished and long-failed jobs deleted");
    }
    Ok(())
}

/// The jobs that ran the full number of times without having a result recorded, whose run is surely over: cut off at
/// shutdown (the worker gave the hold up: no `claimed_by`) and the hold ended before `now`, or still held by a worker
/// (whose process stopped) whose hold ended before `held_before`. The extra wait of the second kind is a grace for a
/// worker that finished the job right before its hold ended and is still writing the result.
fn stranded(now: Timestamp, held_before: Timestamp) -> Condition {
    Condition::all()
        .add(Expr::col(Alias::new("completed_at")).is_null())
        .add(Expr::col(Alias::new("failed_at")).is_null())
        .add(Expr::col(Alias::new("attempts")).gte(Expr::col(Alias::new("max_attempts"))))
        .add(
            Condition::any()
                .add(
                    Condition::all()
                        .add(Expr::col(Alias::new("claimed_by")).is_null())
                        .add(Expr::col(Alias::new("claimed_until")).lt(now)),
                )
                .add(Expr::col(Alias::new("claimed_until")).lt(held_before)),
        )
}

/// The jobs already in the dead-letter queue whose ending ([`failed_for_good`]) nobody finished: the hold for it ran out.
fn unended(now: Timestamp) -> Condition {
    Condition::all()
        .add(Expr::col(Alias::new("completed_at")).is_null())
        .add(Expr::col(Alias::new("failed_at")).is_not_null())
        .add(Expr::col(Alias::new("claimed_until")).lte(now))
}

/// The jobs [`dead_letter_stranded`] works on; the arguments are those of [`stranded`].
pub(in crate::job) fn to_end(now: Timestamp, held_before: Timestamp) -> Condition {
    // Cột đầu của index `…_pending_sweep_idx` đứng ngoài OR: câu hỏi chạy mỗi phút không đọc cả bảng.
    Condition::all()
        .add(Expr::col(Alias::new("completed_at")).is_null())
        .add(Condition::any().add(stranded(now, held_before)).add(unended(now)))
}

/// Moves the [`stranded`] jobs of `module` on `database` to the dead-letter queue, then ends them and those whose
/// worker stopped while ending them, like a last attempt that failed: tracking row, requester told, the runner's
/// [`JobHandler::gave_up`]. At most [`DEAD_PER_CLEANUP`] of each per call.
pub(in crate::job) async fn dead_letter_stranded(
    placement: PlacementId,
    database: &Database,
    module: &str,
    grace: SignedDuration,
    ending: Ending<'_>,
) -> Result<(), Error> {
    let now = Timestamp::now();
    let table = table_name(module);
    let stranded = stranded(now, now - grace);
    // Theo lô (`id IN (SELECT … LIMIT n)`, chạy được trên cả hai database): lượt dọn nằm trên vòng nhận job.
    let batch = Query::select()
        .column(Alias::new("id"))
        .from(Alias::new(&table))
        .cond_where(stranded.clone())
        .limit(DEAD_PER_CLEANUP)
        .to_owned();
    let exhausted = Query::update()
        .table(Alias::new(&table))
        .value(Alias::new("failed_at"), now)
        .value(Alias::new("last_error"), STOPPED_MID_RUN)
        .value(Alias::new("claimed_by"), Option::<String>::None)
        // Hết hạn ngay: vòng dưới (hay worker khác) nhận để kết thúc.
        .value(Alias::new("claimed_until"), now)
        .cond_where(stranded)
        .and_where(Expr::col(Alias::new("id")).in_subquery(batch))
        .to_owned();
    let moved = database.write().execute(&exhausted).await?.rows_affected();
    if moved > 0 {
        tracing::error!(
            module,
            jobs = moved,
            "jobs moved to the dead-letter queue after the worker stopped mid-run"
        );
        metrics::counter!("jobs_failed_total").increment(moved);
    }
    // Từng job một, mỗi job giữ riêng: móc của job trước chậm tới đâu cũng không ăn vào hạn giữ của job sau.
    let holder = Uuid::now_v7().to_string();
    for _ in 0..DEAD_PER_CLEANUP {
        let Some(job) = take_unended(database, &table, &holder).await? else { break };
        let error = job.last_error.as_deref().unwrap_or(STOPPED_MID_RUN);
        failed_for_good(placement, database, ending, &job, error).await;
        ended(database, &table, &holder, job.id).await?;
    }
    Ok(())
}

/// Takes one [`unended`] job for `holder`, for [`ENDING_HOLD`]; `None` when there is none (or another worker just took it).
async fn take_unended(
    database: &Database,
    table: &str,
    holder: &str,
) -> Result<Option<ClaimedJob>, Error> {
    let now = Timestamp::now();
    let one = Query::select()
        .column(Alias::new("id"))
        .from(Alias::new(table))
        .cond_where(unended(now))
        .limit(1)
        .to_owned();
    let take = Query::update()
        .table(Alias::new(table))
        .value(Alias::new("claimed_by"), holder)
        .value(Alias::new("claimed_until"), now + ENDING_HOLD)
        // Nêu lại điều kiện: Postgres đợi worker khác vừa nhận đúng dòng này thì xét lại nó trên dòng mới.
        .cond_where(unended(now))
        .and_where(Expr::col(Alias::new("id")).in_subquery(one))
        .returning(Query::returning().columns(crate::job::claim::returned_columns(table)))
        .to_owned();
    Ok(crate::job::claim::run(database, take).await?.pop())
}

/// The ending of job `id` is over: `holder` gives up its hold. A job queued again meanwhile is left alone.
pub(super) async fn ended(
    database: &Database,
    table: &str,
    holder: &str,
    id: Uuid,
) -> Result<(), Error> {
    let release = Query::update()
        .table(Alias::new(table))
        .value(Alias::new("claimed_by"), Option::<String>::None)
        .value(Alias::new("claimed_until"), Option::<Timestamp>::None)
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .and_where(Expr::col(Alias::new("claimed_by")).eq(holder))
        .and_where(Expr::col(Alias::new("failed_at")).is_not_null())
        .to_owned();
    database.write().execute(&release).await?;
    Ok(())
}

/// What happens once job `job` (held on `database`, placement `placement`) is in the dead-letter queue: the runner's
/// [`JobHandler::gave_up`] marks the work as failed, then its tracking row is finished as failed and the
/// requester is told. Errors are only logged. The caller holds the job until this is over, so when the process stops
/// midway another worker does all of it again. A left-over copy of a job of a tenant
/// now on another placement ends quietly (the real job lives there); while the tenant is being moved only the hook
/// runs (the tracking row and the event would land at the old placement).
pub(super) async fn failed_for_good(
    placement: PlacementId,
    database: &Database,
    ending: Ending<'_>,
    job: &ClaimedJob,
    error: &str,
) {
    let tenant = if job.tenant == NO_TENANT {
        None
    } else {
        match ending.registry.tenant(job.tenant).await {
            Ok(tenant)
                if tenant.placement() != placement || tenant.status() == TenantStatus::Merged =>
            {
                return;
            }
            Ok(tenant) => Some(tenant),
            Err(error) => {
                tracing::warn!(job_id = %job.id, error = %error, "failed job not ended: its tenant is gone");
                return;
            }
        }
    };
    let moving = tenant.as_ref().is_some_and(|tenant| tenant.status() == TenantStatus::Moving);
    if let Some((kind, handler)) = ending.handlers.get_key_value(runner_key(job))
        && let Ok(payload) = serde_json::from_str(&job.payload)
    {
        let context = JobContext::claimed(
            job.id,
            job.kind.clone(),
            payload,
            job.attempts,
            tenant,
            database.clone(),
            Sweeps::of_kind(kind, ending.sweeps),
        );
        // Móc của bên chạy không làm hỏng việc dọn / ghi kết quả: panic hay quá giờ chỉ ghi log.
        let hook = AssertUnwindSafe(handler.gave_up(&context, error)).catch_unwind();
        match tokio::time::timeout(GAVE_UP_LIMIT, hook).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => tracing::error!(job_id = %job.id, kind = %job.kind, "gave_up panicked"),
            Err(_) => tracing::error!(job_id = %job.id, kind = %job.kind, "gave_up timed out"),
        }
    }
    if !moving && let Err(failure) = finished(database, ending.registry, job, Some(error)).await {
        tracing::warn!(job_id = %job.id, error = %failure, "failed job's tracking row not finished");
    }
}

/// Finishes the tracking row of job `job`, if any, and tells the requester: `error` is `None` when it
/// succeeded. A failure to record the event does not run the job again: the job is over.
pub(super) async fn finished(
    database: &Database,
    registry: &DatabaseRegistry,
    job: &ClaimedJob,
    error: Option<&str>,
) -> Result<(), Error> {
    crate::job::runs::finish(database.write(), job.id, error).await?;
    if job.tenant != NO_TENANT
        && let Ok(tenant) = registry.tenant(job.tenant).await
        && let Err(error) = crate::job::runs::announce(&tenant, job.id, error.is_some()).await
    {
        tracing::warn!(job_id = %job.id, error = %error, "job_finished event not recorded");
    }
    Ok(())
}
