//! Running one claimed job and recording its result: success, retry with backoff, a job put back for later (tenant being
//! moved, plan-blocked), a left-over copy at an old placement. What follows a job that failed for good: [`ending`].

use crate::time::Timestamp;
use futures_util::FutureExt as _;
use jiff::SignedDuration;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use sea_orm::{ConnectionTrait, DbErr};
use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use uuid::Uuid;

mod ending;

use ending::{ENDING_HOLD, ended, failed_for_good, finished};
pub(super) use ending::{Ending, KEEP_COMPLETED, cleanup_table, dead_letter_stranded, to_end};

use super::each_tenant::{is_over, runner_key};
use super::worker::Gate;
use super::{ClaimedJob, JobContext, JobHandler, Schedule, Sweeps};
use crate::config::DatabaseBackend;
use crate::database::{Database, is_transient};
use crate::error::Error;
use crate::tenancy::{DatabaseRegistry, NO_TENANT, PlacementId, TenantStatus};

/// Maximum length of a stored error.
const MAX_ERROR_LENGTH: usize = 2000;

/// Runs a claimed job and records the result.
///
/// A tenant being moved to another placement (`moving`): the job is returned to the queue, the run is not
/// counted - the tenant's data is being copied, and the job runs at the destination after the move finishes.
/// The same while the tenant is being provisioned: a split may copy the rows and the job again.
/// A tenant already on another placement: this job row is a leftover copy at the source (a move with
/// `keep_source`) - it is not run, and is marked permanently failed. A job of a tenant merged into another one is not run either: the clean
/// step of the merge ends it. Everything a job needs to run: the
/// database registry (to find the tenant), the per-kind runner, the plan condition.
pub(super) struct JobEnv<'a> {
    pub(super) bounces: &'a Bounces,
    pub(super) registry: &'a DatabaseRegistry,
    pub(super) handlers: &'a HashMap<&'static str, Arc<dyn JobHandler>>,
    pub(super) sweeps: &'a HashMap<&'static str, Sweeps>,
    pub(super) timeouts: &'a HashMap<&'static str, Duration>,
    pub(super) schedules: &'a [Schedule],
    pub(super) gate: &'a Gate,
    pub(super) lease: Duration,
    /// When the job was claimed: taken before the claim computed `claimed_until`, so the hold lasts at least `lease`
    /// from it.
    pub(super) claimed_at: Instant,
}

pub(super) async fn run_job(
    placement: PlacementId,
    database: &Database,
    env: &JobEnv<'_>,
    table: &str,
    worker: &str,
    job: ClaimedJob,
) -> Result<(), Error> {
    let JobEnv {
        registry,
        handlers,
        sweeps,
        timeouts,
        schedules,
        gate,
        lease,
        bounces,
        claimed_at,
    } = env;
    // Khách của job (`NO_TENANT`: job của cả database). Khách không còn: một lần lỗi như mọi lỗi.
    let tenant = if job.tenant == NO_TENANT {
        Ok(None)
    } else {
        registry.tenant(job.tenant).await.map(Some).map_err(|error| describe(&error))
    };
    if let Ok(Some(tenant)) = &tenant {
        // Khách đang dựng (lượt tách chép dữ liệu vào nó, seed chưa xong) cũng chưa chạy việc: bước chép làm lại từ đầu
        // được, việc đã chạy một lần rồi sẽ chạy lần nữa.
        // Khách đã gộp: dữ liệu và việc của nó ở khách nhận. Trả lại, để bước dọn của lượt gộp phân loại (xoá việc đã sang,
        // đánh dấu hỏng việc còn lại); chờ mãi (việc ai đó xếp sau khi gộp xong) thì đánh dấu hỏng ở đây.
        let merged = tenant.status() == TenantStatus::Merged;
        if merged || matches!(tenant.status(), TenantStatus::Moving | TenantStatus::Provisioning) {
            let (delay, times) = bounces.bump(job.id);
            if merged && times >= MOVING_WARN_AT {
                bounces.forget(job.id);
                return left_over(database, table, worker, &job, MERGED.to_owned()).await;
            }
            if times == MOVING_WARN_AT {
                tracing::warn!(
                    job_id = %job.id, kind = %job.kind, tenant_id = %job.tenant, times,
                    status = tenant.status().as_str(),
                    "a job keeps waiting for its tenant to serve: check the tenant's move, split or provisioning"
                );
            }
            return put_back_after(database, table, worker, &job, delay).await;
        }
        bounces.forget(job.id);
        if tenant.placement() != placement {
            let message = format!(
                "the tenant's data moved to placement {}; this job is a left-over copy at the old placement and is \
                 not run",
                tenant.placement()
            );
            return left_over(database, table, worker, &job, message).await;
        }
        if is_over(schedules, &job, Timestamp::now()) {
            return pass_over(database, table, worker, &job).await;
        }
        let module = crate::job::module_of(&job.kind).unwrap_or_default();
        if gate.blocks(module, &job.kind, tenant.id()).await? {
            metrics::counter!("entitlement_denials_total", "kind" => "job").increment(1);
            let delay = gate.delay.unwrap_or(BLOCKED_DELAY);
            return put_back_after(database, table, worker, &job, delay).await;
        }
    }
    let outcome = match (handlers.get_key_value(runner_key(&job)), tenant) {
        (None, _) => Err(format!("no handler is registered for job kind `{}`", job.kind)),
        (_, Err(error)) => Err(format!("tenant `{}`: {error}", job.tenant)),
        (Some((kind, handler)), Ok(tenant)) => match serde_json::from_str(&job.payload) {
            Err(error) => Err(format!("the payload is not valid JSON: {error}")),
            Ok(payload) => {
                let context = JobContext::claimed(
                    job.id,
                    job.kind.clone(),
                    payload,
                    job.attempts,
                    tenant,
                    database.clone(),
                    Sweeps::of_kind(kind, sweeps),
                );
                // Mặc định dừng trước khi hết hạn giữ, để không worker nào khác chạy chồng. Loại
                // job khai thời gian dài hơn (`JobRegistration::timeout`) thì gia hạn giữ trong lúc
                // chạy. Hạn giữ tính từ lúc nhận, không từ lúc chạy: tra khách / gói chậm (database
                // bận) đã ăn bớt phần của nó.
                let held = (*claimed_at + *lease).saturating_duration_since(Instant::now());
                if held <= hold_margin(*lease) {
                    // Hạn giữ (gần) hết trước khi kịp chạy (tra khách / gói chậm): không chạy — worker khác có thể sắp
                    // nhận. Trả lại hàng đợi, không tính lượt này (job chưa chạy bước nào); worker khác đã nhận thì
                    // điều kiện `claimed_by` không cho đụng.
                    tracing::warn!(job_id = %job.id, kind = %job.kind, "job not run: its hold ended before it started");
                    return put_back_after(database, table, worker, &job, SignedDuration::ZERO)
                        .await;
                }
                let short = std::cmp::max(held.saturating_sub(Duration::from_secs(30)), held / 2);
                let limit = timeouts.get(runner_key(&job)).copied().unwrap_or(short);
                // Handler panic: ghi như một lần lỗi (thử lại, rồi vào dead-letter queue) thay
                // vì để job nằm đó tới hết hạn giữ rồi chạy lại mãi.
                // Span của job mang khách: mọi log trong lúc chạy tra được theo khách.
                // Tên theo semantic conventions của messaging (`process <đích>`): mỗi loại job là một đích.
                let span_name = format!("process {}", job.kind);
                let span = tracing::info_span!(
                    "job",
                    job_id = %job.id,
                    kind = %job.kind,
                    tenant_id = tracing::field::Empty,
                    "otel.name" = span_name.as_str(),
                    "otel.kind" = "consumer",
                    "messaging.operation.type" = "process",
                    "messaging.destination.name" = %job.kind,
                    "messaging.message.id" = %job.id,
                );
                if let Some(tenant) = &context.tenant {
                    span.record("tenant_id", tracing::field::display(tenant.id()));
                }
                // Nối vào trace của request đã xếp job (nếu bảng lưu `traceparent`).
                crate::telemetry::follow(&span, job.traceparent.as_deref());
                let run =
                    AssertUnwindSafe(tracing::Instrument::instrument(handler.run(&context), span))
                        .catch_unwind();
                let timed = tokio::time::timeout(limit, run);
                let outcome = if limit > short {
                    // `select!` chạy hai việc cùng lúc và lấy việc xong trước: job xong thì bỏ
                    // vòng gia hạn; mất quyền giữ thì bỏ (drop) future của job — job bị dừng.
                    // `biased`: xét vòng gia hạn trước — hạn giữ đã qua thì nó trả ngay, handler không chạy bước nào.
                    tokio::select! {
                        biased;
                        lost = keep_claim(database, table, worker, job.id, *lease, *claimed_at) => {
                            tracing::warn!(
                                job_id = %job.id,
                                kind = %job.kind,
                                error = %lost,
                                "job stopped: this worker lost its claim on it"
                            );
                            None
                        }
                        outcome = timed => Some(outcome),
                    }
                } else {
                    Some(timed.await)
                };
                match outcome {
                    // Không còn là job của worker này: không ghi kết quả (lệnh ghi bên dưới chỉ ghi
                    // khi `claimed_by` còn là worker này nên cũng không ghi được).
                    None => return Ok(()),
                    Some(Ok(Ok(Ok(())))) => Ok(()),
                    // Khách mà job làm việc trên đó đang dời (job của cả database ghi vào khách): chưa chạy
                    // được, không phải lỗi của job — trả về hàng đợi như job của khách đang dời.
                    Some(Ok(Ok(Err(error)))) if error.code() == "tenant_moving" => {
                        let (delay, _) = bounces.bump(job.id);
                        return put_back_after(database, table, worker, &job, delay).await;
                    }
                    // Bên chạy xin hoãn (hạn mức chưa cho): trả về hàng đợi tới lúc nó nêu, không tính lượt này.
                    Some(Ok(Ok(Err(error))))
                        if let Some(deferred) = super::defer::Deferred::of(&error) =>
                    {
                        bounces.forget(job.id);
                        return put_off(database, table, worker, &job, deferred).await;
                    }
                    Some(Ok(Ok(Err(error)))) => Err(describe(&error)),
                    Some(Ok(Err(_))) => Err("the job handler panicked".to_owned()),
                    Some(Err(_)) => Err(format!("timed out after {} seconds", limit.as_secs())),
                }
            }
        },
    };
    // Tới đây job không bị trả về vì khách đang dời: bỏ bộ đếm (kể cả job của cả database, không qua nhánh khách).
    bounces.forget(job.id);
    let now = Timestamp::now();
    let failed = outcome.is_err() && job.attempts >= job.max_attempts;
    let mut update = Query::update();
    if failed {
        // Hỏng hẳn: giữ tiếp tới khi móc `gave_up` xong, để tiến trình chết giữa chừng thì worker khác làm nốt.
        update.value(Alias::new("claimed_until"), now + ENDING_HOLD);
    } else {
        update
            .value(Alias::new("claimed_by"), Option::<String>::None)
            .value(Alias::new("claimed_until"), Option::<Timestamp>::None);
    }
    update
        .table(Alias::new(table))
        .and_where(Expr::col(Alias::new("id")).eq(job.id))
        // Chỉ ghi khi job còn là của worker này (chưa hết hạn giữ và bị worker khác lấy).
        .and_where(Expr::col(Alias::new("claimed_by")).eq(worker));
    match &outcome {
        Ok(()) => {
            update.value(Alias::new("completed_at"), now);
            // Xong rồi thì không cần dữ liệu nữa: xoá đi, để link chứa token (đặt lại mật
            // khẩu, xác minh email…) không nằm lại trong bảng job thêm nhiều ngày.
            update.value(Alias::new("payload"), "null");
            metrics::counter!("jobs_completed_total").increment(1);
        }
        Err(error) => {
            let message: String = error.chars().take(MAX_ERROR_LENGTH).collect();
            update.value(Alias::new("last_error"), message.clone());
            if failed {
                update.value(Alias::new("failed_at"), now);
                tracing::error!(
                    job_id = %job.id,
                    kind = %job.kind,
                    attempts = job.attempts,
                    error = %message,
                    "job failed for good; it is in the dead-letter queue"
                );
                metrics::counter!("jobs_failed_total").increment(1);
            } else {
                update.value(Alias::new("run_at"), now + super::backoff::retry_delay(job.attempts));
                tracing::warn!(
                    job_id = %job.id,
                    kind = %job.kind,
                    attempts = job.attempts,
                    error = %message,
                    "job failed; will retry"
                );
                metrics::counter!("jobs_retried_total").increment(1);
            }
        }
    }
    // Không còn là job của worker này (hết hạn giữ, bị trả về hàng đợi): bên giữ nó bây giờ ghi kết quả.
    if database.write().execute(&update).await?.rows_affected() == 0 {
        return Ok(());
    }
    let ending = Ending { registry, handlers, sweeps };
    match &outcome {
        Ok(()) => finished(database, registry, &job, None).await?,
        Err(error) if failed => {
            failed_for_good(placement, database, ending, &job, error).await;
            ended(database, table, worker, job.id).await?;
        }
        Err(_) => {}
    }
    Ok(())
}

/// Renews the hold on job `id` every third of `lease`, until the hold is lost - then it returns the reason. It returns
/// only when the job must be stopped; if the job finishes first this future is dropped.
///
/// The hold is lost when no row has `claimed_by` as this worker any more (a command or another worker took the job),
/// or when renewals keep failing (the database cannot be reached): the job is stopped shortly before the last
/// successful renewal - or the claim, `claimed_at` - is a full `lease` old. Past that point another worker may claim
/// the job and run it too. Except on SQLite while a long write transaction (often the job's own copy) holds the only
/// write connection: no worker can claim anything then, so the renewal keeps waiting for its turn. A failed renewal is
/// tried again sooner than the usual third of the lease, and each one is cut off where the hold ends.
async fn keep_claim(
    database: &Database,
    table: &str,
    worker: &str,
    id: Uuid,
    lease: Duration,
    claimed_at: Instant,
) -> String {
    let every = std::cmp::max(lease / 3, Duration::from_millis(200));
    let Ok(length) = SignedDuration::try_from(lease) else {
        return "the lease is too long".to_owned();
    };
    // Dừng sớm hơn lúc hết giữ một chút: bỏ future của job cần thời gian, và đồng hồ của worker khác có thể nhanh hơn.
    let margin = hold_margin(lease);
    // Hạn thật (`claimed_until`) tính theo đồng hồ hệ thống, worker khác so với đồng hồ của nó: giả định đồng hồ các
    // máy lệch nhau (và bị chỉnh giờ giữa hai lần gia hạn) ít hơn `margin`, như mọi chỗ dùng hạn giữ của hàng đợi.
    // Đồng hồ đơn điệu (`Instant`): đo "đã bao lâu" không bị chỉnh giờ hệ thống làm lệch. `claimed_at` lấy trước lúc
    // tính `claimed_until` của lần nhận, mỗi lần gia hạn lấy trước lúc tính hạn mới: hạn thật không sớm hơn ước tính.
    let mut held_until = claimed_at + lease;
    let mut next = claimed_at + every;
    // SQLite: lần gia hạn gần nhất hỏng chỉ vì một transaction ghi khác đang giữ khoá ghi duy nhất.
    let mut queued = false;
    let sqlite = database.backend() == DatabaseBackend::Sqlite;
    loop {
        let stop_at = held_until.checked_sub(margin).unwrap_or(held_until);
        let wake = if queued { next } else { std::cmp::min(next, stop_at) };
        tokio::time::sleep_until(wake.into()).await;
        let sent = Instant::now();
        if sent >= stop_at && !queued {
            return format!(
                "the lease could not be renewed for {} ms; another worker may take the job",
                sent.saturating_duration_since(held_until.checked_sub(lease).unwrap_or(claimed_at))
                    .as_millis()
            );
        }
        let mut update = Query::update();
        update
            .table(Alias::new(table))
            .value(Alias::new("claimed_until"), Timestamp::now() + length)
            .and_where(Expr::col(Alias::new("id")).eq(id))
            .and_where(Expr::col(Alias::new("claimed_by")).eq(worker))
            .and_where(Expr::col(Alias::new("completed_at")).is_null())
            .and_where(Expr::col(Alias::new("failed_at")).is_null());
        // Lần gia hạn treo (database không trả lời) không được kéo quá lúc phải dừng, cũng không quá một nhịp: bỏ nó
        // để thử lần mới (có thể trên kết nối khác). Lần bị bỏ vẫn có thể commit sau phía server: job chỉ bị giữ lâu
        // hơn (tới hạn mới đó), không chạy chồng.
        let wait = if queued { every } else { std::cmp::min(stop_at - sent, every) };
        let renewed = tokio::time::timeout(wait, database.write().execute(&update)).await;
        match renewed {
            Ok(Ok(result)) if result.rows_affected() == 0 => {
                return "another worker or a command took the job back".to_owned();
            }
            Ok(Ok(_)) => {
                held_until = sent + lease;
                next = sent + every;
                queued = false;
            }
            // Lỗi: thử lại sớm hơn nhịp thường, tới khi gia hạn được hay tới lúc phải dừng.
            Ok(Err(error)) => {
                tracing::warn!(job_id = %id, error = %error, "cannot extend a job's lease");
                queued = sqlite
                    && (matches!(error, DbErr::ConnectionAcquire(_)) || is_transient(&error));
                next = sent + retry_after_failure(every);
            }
            Err(_) => {
                tracing::warn!(job_id = %id, "extending a job's lease timed out");
                queued = sqlite;
                next = sent + retry_after_failure(every);
            }
        }
        if queued {
            // Xếp hàng lại ngay: khoá ghi vừa nhả là gia hạn, hay biết ngay job đã sang worker khác.
            next = Instant::now() + Duration::from_millis(50);
        }
    }
}

/// How long before its hold ends a job is stopped (or not started): dropping the job's future takes time, and another
/// worker's clock may run ahead.
fn hold_margin(lease: Duration) -> Duration {
    std::cmp::min(lease / 10, Duration::from_secs(10))
}

/// After a failed renewal, the next one is tried after a quarter of the usual interval (at least 50 ms).
fn retry_after_failure(every: Duration) -> Duration {
    std::cmp::max(every / 4, Duration::from_millis(50))
}

/// A tenant being moved: wait this long before taking the tenant's jobs again (the first time; see [`Bounces`]).
const MOVING_DELAY: SignedDuration = SignedDuration::from_secs(30);

/// What the dead-letter queue records for a job of a tenant merged into another one.
pub(crate) const MERGED: &str = "the tenant was merged into another tenant; this work never ran";

/// A plan-blocked job: wait this long (when the program does not set otherwise).
const BLOCKED_DELAY: SignedDuration = SignedDuration::from_secs(3600);

/// Jobs put back because their tenant is being moved: how many times each, so the wait grows (a tenant stuck in
/// `moving` does not bring the job back every 30 seconds forever). In memory, per worker: a restart starts again from
/// the shortest wait, which is only a few extra cheap claims.
#[derive(Default)]
pub(super) struct Bounces(Mutex<HashMap<Uuid, u32>>);

/// More jobs than this are tracked: the map is cleared (the waits start again from the shortest).
const BOUNCES_MAX: usize = 10_000;
/// The longest wait for a tenant being moved.
const MOVING_DELAY_MAX: SignedDuration = SignedDuration::from_mins(15);
/// A job put back this many times logs a warning once.
const MOVING_WARN_AT: u32 = 20;

impl Bounces {
    /// Counts one more put-back of job `id`: the wait before it runs again and how many times it was put back.
    fn bump(&self, id: Uuid) -> (SignedDuration, u32) {
        let mut map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if map.len() >= BOUNCES_MAX && !map.contains_key(&id) {
            map.clear();
        }
        let times = map.entry(id).and_modify(|times| *times = times.saturating_add(1)).or_insert(1);
        (moving_delay(*times), *times)
    }

    /// The job ran (or ended): its count is no longer needed.
    fn forget(&self, id: Uuid) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).remove(&id);
    }
}

/// Wait before the `times`-th return of a job of a tenant being moved: 30 s, doubling, up to 15 minutes.
fn moving_delay(times: u32) -> SignedDuration {
    let doublings = Ord::min(times.saturating_sub(1), 10);
    let delay = MOVING_DELAY.saturating_mul(1_i32 << doublings);
    Ord::min(delay, MOVING_DELAY_MAX)
}

/// Returns the just-claimed job to the queue, to run again after `delay`, not counting this run.
async fn put_back_after(
    database: &Database,
    table: &str,
    worker: &str,
    job: &ClaimedJob,
    delay: SignedDuration,
) -> Result<(), Error> {
    let mut update = Query::update();
    update
        .table(Alias::new(table))
        .value(Alias::new("claimed_by"), Option::<String>::None)
        .value(Alias::new("claimed_until"), Option::<Timestamp>::None)
        .value(Alias::new("attempts"), Expr::col(Alias::new("attempts")).sub(1))
        .value(Alias::new("run_at"), Timestamp::now() + delay)
        .and_where(Expr::col(Alias::new("id")).eq(job.id))
        .and_where(Expr::col(Alias::new("claimed_by")).eq(worker));
    database.write().execute(&update).await?;
    tracing::debug!(job_id = %job.id, tenant_id = %job.tenant, "job put back for later");
    Ok(())
}

/// Returns the just-run job to the queue, due at the time `deferred` names (at least now, at most
/// [`MAX_DEFER`](super::defer::MAX_DEFER) ahead), not counting this run: the runner asked to wait (see [`Deferred`](super::defer::Deferred)).
async fn put_off(
    database: &Database,
    table: &str,
    worker: &str,
    job: &ClaimedJob,
    deferred: super::defer::Deferred,
) -> Result<(), Error> {
    let ceiling = SignedDuration::try_from(super::defer::MAX_DEFER).unwrap_or(SignedDuration::ZERO);
    let delay = (deferred.at() - Timestamp::now()).clamp(SignedDuration::ZERO, ceiling);
    put_back_after(database, table, worker, job, delay).await?;
    metrics::counter!("jobs_deferred_total").increment(1);
    tracing::debug!(job_id = %job.id, kind = %job.kind, wait_ms = delay.as_millis(), "job put off by its runner");
    Ok(())
}

/// Ends the hold of `worker` on job `id` now, as if its lease ran out, and drops `claimed_by` (the worker stopped it at
/// shutdown; nobody holds it): the job is
/// due again at once, and this run counts like any run a stopped process did not finish — a job cut off at every
/// attempt still reaches the dead-letter queue (through [`dead_letter_stranded`], as [`STOPPED_MID_RUN`]). A job that recorded its
/// result, or that another worker took over, is left alone. Returns whether the hold was ended.
pub(super) async fn end_lease(
    database: &Database,
    table: &str,
    worker: &str,
    id: Uuid,
) -> Result<bool, Error> {
    // Bỏ cả `claimed_by`: không worker nào còn giữ job — lượt dead-letter biết lần chạy này chắc chắn đã dừng, không
    // phải chờ ân hạn dành cho worker có thể còn đang ghi kết quả.
    let mut update = Query::update();
    update
        .table(Alias::new(table))
        .value(Alias::new("claimed_by"), Option::<String>::None)
        .value(Alias::new("claimed_until"), Timestamp::now())
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .and_where(Expr::col(Alias::new("claimed_by")).eq(worker))
        .and_where(Expr::col(Alias::new("completed_at")).is_null())
        .and_where(Expr::col(Alias::new("failed_at")).is_null());
    Ok(database.write().execute(&update).await?.rows_affected() > 0)
}

/// A tenant's job of a turn of a schedule that is over (see [`is_over`]): done without running.
async fn pass_over(
    database: &Database,
    table: &str,
    worker: &str,
    job: &ClaimedJob,
) -> Result<(), Error> {
    let mut update = Query::update();
    update
        .table(Alias::new(table))
        .value(Alias::new("claimed_by"), Option::<String>::None)
        .value(Alias::new("claimed_until"), Option::<Timestamp>::None)
        .value(Alias::new("completed_at"), Timestamp::now())
        .value(Alias::new("payload"), "null")
        .value(Alias::new("last_error"), "not run: a later turn of the schedule had started")
        .and_where(Expr::col(Alias::new("id")).eq(job.id))
        .and_where(Expr::col(Alias::new("claimed_by")).eq(worker));
    database.write().execute(&update).await?;
    tracing::debug!(job_id = %job.id, tenant_id = %job.tenant, kind = %job.kind, "job of an earlier turn not run");
    Ok(())
}

/// A job of a tenant that has been moved to another placement: a leftover copy at the source, not run.
async fn left_over(
    database: &Database,
    table: &str,
    worker: &str,
    job: &ClaimedJob,
    message: String,
) -> Result<(), Error> {
    let mut update = Query::update();
    update
        .table(Alias::new(table))
        .value(Alias::new("claimed_by"), Option::<String>::None)
        .value(Alias::new("claimed_until"), Option::<Timestamp>::None)
        .value(Alias::new("failed_at"), Timestamp::now())
        .value(Alias::new("last_error"), message)
        .and_where(Expr::col(Alias::new("id")).eq(job.id))
        .and_where(Expr::col(Alias::new("claimed_by")).eq(worker));
    database.write().execute(&update).await?;
    tracing::warn!(job_id = %job.id, tenant_id = %job.tenant, "left-over job of a moved or merged tenant not run");
    Ok(())
}

/// The error with its root cause, so operators know what to fix.
fn describe(error: &Error) -> String {
    match std::error::Error::source(error) {
        Some(source) => format!("{}: {source}", error.code()),
        None => format!("{}: {}", error.code(), error.message()),
    }
}

#[cfg(test)]
mod tests;
