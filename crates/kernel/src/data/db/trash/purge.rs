//! Emptying the trash after the retention period: one schedule per module that has a trash, one job per database,
//! each row purged in its own tenant by the module.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, PoisonError};

use futures_util::FutureExt as _;
use uuid::Uuid;

use super::{DELETED_AT, SoftDelete, Trashed};
use crate::config::{ConfigReader, Invalid, Setting};
use crate::db::{Col, Cond, Queries as _, Record, Tenant, TenantKey};
use crate::error::{Error, ErrorKind};
use crate::job::{JobContext, JobHandler, JobRegistration, Schedule};
use crate::tenancy::{CrossTenant, TenantContext, TenantDirectory, TenantId};
use crate::time::{Duration, Timestamp};

/// Days a row stays in the trash before the daily purge deletes it for good.
pub(crate) const RETENTION_DAYS: Setting = Setting::new(
    "AUTOXIDE_TRASH_RETENTION_DAYS",
    "Days a deleted record stays in the trash of its module (restorable) before a daily job deletes it for \
     good (1 to 3650).",
)
.with_default("30");

/// Default of [`RETENTION_DAYS`].
pub(crate) const DEFAULT_RETENTION_DAYS: i64 = 30;

/// Reads [`RETENTION_DAYS`].
pub(crate) fn read_retention(reader: &mut ConfigReader<'_>) -> Result<Duration, Invalid> {
    reader
        .get_with(&RETENTION_DAYS, |raw| crate::config::parse_in_range(raw, 1i64, 3650))
        .map(Duration::from_days)
}

/// Rows read per pass of the purge job.
const BATCH: u64 = 500;
/// Rows offered to the module in one call. Fewer than [`BATCH`]: a call that does not answer holds the run for one
/// [`CALL_LIMIT`], which must be enough for this many rows.
const CALL_ROWS: usize = 100;
/// How long one call of [`Purge::purge`] may take: [`CALL_ROWS`] rows whose files, with their variants, are deleted from a
/// remote storage one after the other (more than a second for each row).
const CALL_LIMIT: std::time::Duration = std::time::Duration::from_secs(120);
/// A failed call that took this part of [`CALL_LIMIT`] is as bad for the run as one cut for time.
const SLOW_PART: u32 = 4;
/// How long one run may take: it goes on until every row past its retention was offered to the module, except
/// some of a tenant whose purge fails ([`FAILURES`], [`WALK_FAILURES`]).
const TIME_LIMIT: std::time::Duration = std::time::Duration::from_secs(3600);
/// Failed calls among the rows of one pass ([`BATCH`]) after which a run puts a tenant aside until every other one had its
/// turn: its file storage may be down, and the others wait. One is enough when it was slow, or for the passes after it.
const FAILURES: usize = 3;
/// Failed calls after which [`PurgeJob::walk`] stops, on each side of the row it starts at. Finding the one bad row of a
/// call takes 8 (100 rows halved down to 1).
const WALK_FAILURES: usize = 20;
/// What a slow failure counts for among [`WALK_FAILURES`].
const SLOW_COUNTS: usize = 10;

/// What a module does to delete trashed rows for good, in their tenant: the same as its "delete for good" endpoint
/// (events, files in storage, quota, links). Registered through [`Trash::purge_job`].
//
// `#[async_trait]`: Rust chưa cho gọi hàm `async` của trait qua `dyn Trait`.
#[async_trait::async_trait]
pub trait Purge: Send + Sync {
    /// Deletes for good the rows `ids` of `tenant` that are still in the trash and were trashed before
    /// `trashed_before` (check both inside the write transaction: a row may have been restored, or trashed again,
    /// since the job read it). Called again after an error, with the same rows or some of them (the job looks for the
    /// rows that fail, so that they do not hold back the others): purging must tolerate it. A panic counts as an error, and
    /// so does a call that takes longer than two minutes (at most 100 rows are given): it is dropped where it waits, and its
    /// open transaction is rolled back. Never block the thread in it: such a call cannot be cut.
    async fn purge(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
        trashed_before: Timestamp,
    ) -> Result<(), Error>;
}

/// The trash of one module: its retention period, and the purge job. `context.kernel::<Trash>()?` in `start`.
#[derive(Clone)]
pub struct Trash {
    retention: Duration,
    call_limit: std::time::Duration,
    // `None`: bản dựng cho test của module (`standalone`), không có sổ khách để job dọn mở khách.
    tenants: Option<TenantDirectory>,
}

impl std::fmt::Debug for Trash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Trash").field("retention", &self.retention).finish_non_exhaustive()
    }
}

impl Trash {
    pub(crate) fn new(retention: Duration, tenants: TenantDirectory) -> Self {
        Trash { retention, call_limit: CALL_LIMIT, tenants: Some(tenants) }
    }

    /// A standalone `Trash` (the default 30 days), for module tests that build their service by hand. Its purge
    /// job cannot open tenants: register the job from `StartContext` (`context.kernel::<Trash>()`).
    pub fn standalone() -> Self {
        Trash {
            retention: Duration::from_days(DEFAULT_RETENTION_DAYS),
            call_limit: CALL_LIMIT,
            tenants: None,
        }
    }

    /// The same trash, whose purge job cuts a call of [`Purge::purge`] after `limit` instead of two minutes. For tests
    /// only (feature `testing`).
    #[autoxide_macros::unstable_pub(feature = "testing")]
    #[must_use]
    pub fn with_call_limit(mut self, limit: std::time::Duration) -> Self {
        self.call_limit = limit;
        self
    }

    /// How long a row stays in the trash (`AUTOXIDE_TRASH_RETENTION_DAYS`).
    pub fn retention(&self) -> Duration {
        self.retention
    }

    /// What a trash list shows about a row trashed at `deleted_at` by `deleted_by`; `None` for a live row.
    pub fn trashed(
        &self,
        deleted_at: Option<Timestamp>,
        deleted_by: Option<Uuid>,
    ) -> Option<Trashed> {
        deleted_at.map(|deleted_at| Trashed {
            deleted_at,
            deleted_by,
            purge_after: deleted_at + self.retention,
        })
    }

    /// The daily schedule of the purge job `kind` (`<module>.<name>`), for `Manifest::schedules`.
    pub fn schedule(kind: &'static str) -> Schedule {
        Schedule::new(kind, kind, std::time::Duration::from_secs(86_400))
    }

    /// The purge job `kind` of record `R`, for `StartContext::job`: on each database, finds the rows of every tenant
    /// trashed longer than the retention period, then calls `purge` in the tenant of the rows. `reason` is the
    /// cross-tenant reason the module declares for it (`Manifest::cross_tenant`). A run reaches the rows of every tenant,
    /// however many rows the others have. When a purge fails, the rows of that tenant are offered again after the other
    /// tenants, in smaller and smaller parts and from the newest row or a random one on, up to a number of failures: a row
    /// that cannot be purged does not hold back the others for good, but the more such rows a tenant has, the more runs the
    /// others may take. Rows of a tenant missing from the registry are left in place with a warning: only the module, in the
    /// row's tenant, knows what goes with a row (content in storage…).
    pub fn purge_job<R>(
        &self,
        kind: &'static str,
        reason: CrossTenant,
        purge: Arc<dyn Purge>,
    ) -> JobRegistration
    where
        R: SoftDelete + Record<Scope = Tenant>,
    {
        let job = PurgeJob::<R> {
            retention: self.retention,
            call_limit: self.call_limit,
            tenants: self.tenants.clone(),
            reason,
            purge,
            aside: Mutex::default(),
            _marker: std::marker::PhantomData,
        };
        JobRegistration::new(kind, Arc::new(job)).timeout(TIME_LIMIT)
    }
}

struct PurgeJob<R> {
    retention: Duration,
    call_limit: std::time::Duration,
    tenants: Option<TenantDirectory>,
    reason: CrossTenant,
    purge: Arc<dyn Purge>,
    /// The tenants whose purge failed in this process and has not succeeded since: in the next run their turn comes after
    /// the others from the start.
    // Chỉ nhớ trong bộ nhớ (mất khi khởi động lại thì học lại). Dòng đọc theo id cố định, nên không nhớ thì đủ nhiều khách
    // treo đứng đầu sẽ ăn hết giờ của mọi lượt, và khách đứng sau không bao giờ tới lượt.
    aside: Mutex<HashSet<TenantId>>,
    _marker: std::marker::PhantomData<fn() -> R>,
}

/// A failed call into the code of the module.
struct Missed {
    error: Error,
    /// The call did not answer in time, or took long to fail.
    slow: bool,
}

/// A tenant whose purge failed in this run: some of its rows are still in the trash.
#[derive(Default)]
struct Behind {
    failures: usize,
    /// Groups of rows left in place so far.
    groups: usize,
    /// A random row among those left.
    random: Uuid,
    /// The last row left (rows are read by id, so the newest).
    newest: Uuid,
}

impl Behind {
    /// Notes `ids`, left in place. Any of the rows left may become the random one, whatever their number: group `n` takes
    /// the place of the earlier ones once in `n` times.
    fn leave(&mut self, ids: &[Uuid]) {
        self.groups += 1;
        if random_below(self.groups) == 0
            && let Some(id) = ids.get(random_below(ids.len()))
        {
            self.random = *id;
        }
        self.newest = ids.last().copied().unwrap_or(self.newest);
    }

    /// The row [`PurgeJob::walk`] starts at.
    // Nửa số lượt từ dòng mới nhất: dòng hỏng thường là dòng cũ còn lại từ các lượt trước, nên dòng lành dồn ở cuối và đi
    // hết trong một lượt. Nửa còn lại ngẫu nhiên: cuối cũng có thể toàn dòng hỏng.
    fn start(&self) -> Uuid {
        if random_below(2) == 0 { self.newest } else { self.random }
    }
}

/// A random number below `bound`; 0 if the system has no randomness to give.
fn random_below(bound: usize) -> usize {
    let mut bytes = [0u8; 4];
    match getrandom::fill(&mut bytes) {
        Ok(()) => usize::try_from(u32::from_le_bytes(bytes)).unwrap_or(0) % bound.max(1),
        Err(_) => 0,
    }
}

impl<R> PurgeJob<R>
where
    R: SoftDelete + Record<Scope = Tenant>,
{
    /// The tenants to serve last; only a memory of earlier runs, so a panic of another thread does not spoil it.
    fn aside(&self) -> std::sync::MutexGuard<'_, HashSet<TenantId>> {
        self.aside.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Calls the module. A call that panics or does not answer in time is a failure of its tenant, like an error: the run
    /// goes on.
    // `AssertUnwindSafe`: sau panic không ai dùng lại thứ dở dang của lần gọi đó; transaction mở trong nó bị thả, tức rollback.
    // Hết hạn cũng là thả future như vậy. `timeout` nằm trong `catch_unwind` để panic lúc thả cũng bị bắt.
    async fn call(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
        before: Timestamp,
    ) -> Result<(), Missed> {
        let started = tokio::time::Instant::now();
        let limit = self.call_limit;
        let call = AssertUnwindSafe(async {
            tokio::time::timeout(limit, async { self.purge.purge(tenant, ids, before).await }).await
        });
        let error = match call.catch_unwind().await {
            Ok(Ok(Ok(()))) => return Ok(()),
            Ok(Ok(Err(error))) => error,
            Ok(Err(_)) => {
                tracing::warn!(tenant = %tenant.id(), rows = ids.len(), "purging trashed rows was cut: no answer in time");
                Error::internal(format!("no answer after {} seconds", limit.as_secs()))
            }
            Err(_) => {
                tracing::error!(tenant = %tenant.id(), rows = ids.len(), "the module panicked while purging trashed rows");
                Error::internal("the purge of the module panicked")
            }
        };
        Err(Missed { error, slow: started.elapsed() >= limit / SLOW_PART })
    }

    /// Offers the rows of a tenant whose purge failed again, from row `start` up, then from `start` down, halving each part
    /// that fails: the rows that can be purged go, those that cannot stay. Each side ends after [`WALK_FAILURES`] failures (a
    /// slow one counts for [`SLOW_COUNTS`]).
    // Vì sao bắt đầu ở một dòng ngẫu nhiên: không có chỗ nhớ "lượt trước dừng ở đâu" (thêm cột là một migration), mà bắt
    // đầu ở chỗ cố định thì đủ nhiều dòng hỏng đứng đầu là dòng sau không bao giờ tới lượt. Dòng nào cũng có thể là dòng
    // bắt đầu, và khi đó nó được thử một mình trước hết, nên sớm muộn cũng đi, dù trần số lần hỏng thấp tới đâu.
    async fn walk(
        &self,
        tenant: &TenantContext,
        start: Uuid,
        before: Timestamp,
    ) -> Result<(), Error> {
        let id = Col::<R, Uuid>::new("id");
        let deleted_at = Col::<R, Option<Timestamp>>::new(DELETED_AT);
        // `read_latest()`: dòng đọc ở đây dẫn tới việc xoá; module vẫn kiểm lại từng dòng trong transaction ghi.
        let read = tenant.db().read_latest();
        let due = || read.find::<R>().only_deleted().filter(deleted_at.lt(Some(before)));
        let mut failure = None;
        // Lần gọi chậm mà hỏng thì từ đó đưa ít dòng hơn: module chỉ chậm chứ không treo vẫn kịp trong hạn.
        let mut size = CALL_ROWS;
        for up in [true, false] {
            let mut failures = 0;
            let mut last: Option<Uuid> = None;
            'side: loop {
                let rows = match (up, last) {
                    (true, None) => due().filter(id.gte(start)).order_asc(id),
                    (true, Some(last)) => due().filter(id.gt(last)).order_asc(id),
                    (false, last) => due().filter(id.lt(last.unwrap_or(start))).order_desc(id),
                };
                let rows = rows.limit(BATCH).select((id,)).all().await?;
                let ids: Vec<Uuid> = rows.into_iter().map(|(id,)| id).collect();
                let full = ids.len() as u64 == BATCH;
                let mut opening = last.is_none();
                last = ids.last().copied();
                let mut parts = vec![ids];
                while let Some(mut ids) = parts.pop() {
                    let take = if std::mem::take(&mut opening) { 1 } else { size };
                    if ids.len() > take {
                        parts.push(ids.split_off(take));
                    }
                    if ids.is_empty() {
                        continue;
                    }
                    let Err(missed) = self.call(tenant, &ids, before).await else { continue };
                    if let [row] = ids[..] {
                        tracing::warn!(tenant = %tenant.id(), %row, code = missed.error.code(), "a trashed row cannot be purged");
                    }
                    failure.get_or_insert(missed.error);
                    if missed.slow {
                        failures += SLOW_COUNTS;
                        // Một dòng đứng riêng mà chậm là lỗi của dòng đó, không phải vì đưa nhiều.
                        if ids.len() > 1 {
                            size = ids.len() / 2;
                        }
                    } else {
                        failures += 1;
                    }
                    // Dòng đã đi mà vẫn báo lỗi (nơi lưu file hỏng, module xoá dòng trước nội dung sau): không dòng nào
                    // chặn đường, thử tiếp chỉ thêm lần gọi vào nơi đang hỏng.
                    if !due().filter(id.is_in(ids.iter().copied())).exists().await? {
                        return failure.map_or(Ok(()), Err);
                    }
                    if failures >= WALK_FAILURES {
                        break 'side;
                    }
                    if ids.len() > 1 {
                        let far = ids.split_off(ids.len() / 2);
                        parts.extend([far, ids]);
                    }
                }
                if !full {
                    break;
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

#[async_trait::async_trait]
impl<R> JobHandler for PurgeJob<R>
where
    R: SoftDelete + Record<Scope = Tenant>,
{
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenants) = &self.tenants else {
            return Err(Error::internal(
                "the purge job of a standalone `Trash` cannot open tenants: get the `Trash` from `StartContext`",
            ));
        };
        let sweep = job.sweep_all_tenants(&self.reason)?;
        let before = Timestamp::now() - self.retention;
        let (id, tenant_id) = (Col::<R, Uuid>::new("id"), Col::<R, TenantKey>::new("tenant_id"));
        let deleted_at = Col::<R, Option<Timestamp>>::new(DELETED_AT);
        // Con trỏ gồm cả khách: khoá chính của bảng có thể là (khách, id), hai khách có dòng trùng id thì không bỏ sót dòng nào.
        let mut after: Option<(TenantKey, Uuid)> = None;
        let mut failure = None;
        let mut behind: HashMap<TenantId, Behind> = HashMap::new();
        let mut missing: HashSet<TenantId> = HashSet::new();
        let read = sweep.read();
        // Đi hết mọi dòng quá hạn, không đặt trần số dòng mỗi lượt: dòng đọc theo id, nên có trần thì khách có nhiều dòng cũ
        // (nhất là dòng xoá không được, còn nguyên ở lượt sau) chiếm hết lượt và khách đứng sau không bao giờ được dọn.
        loop {
            // tenant-scope: job dọn thùng rác của cả database (một job mỗi database), xoá ở đúng khách của từng dòng.
            let mut find = read.find::<R>().only_deleted().filter(deleted_at.lt(Some(before)));
            if let Some((tenant, row)) = after {
                let further = Cond::any().with(id.gt(row)).with(tenant_id.gt(tenant));
                find = find.filter(id.gte(row)).filter(further);
            }
            let rows = find
                .order_asc(id)
                .order_asc(tenant_id)
                .limit(BATCH)
                .select((tenant_id, id))
                .all()
                .await?;
            let full = rows.len() as u64 == BATCH;
            after = rows.last().copied().or(after);
            let mut by_tenant: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
            for (tenant, row) in rows {
                by_tenant.entry(tenant.as_uuid()).or_default().push(row);
            }
            for (tenant, ids) in by_tenant {
                let tenant_id = TenantId::from_uuid(tenant);
                if missing.contains(&tenant_id) {
                    continue;
                }
                if self.aside().contains(&tenant_id) {
                    behind.entry(tenant_id).or_default().failures = FAILURES;
                }
                for ids in ids.chunks(CALL_ROWS) {
                    if let Some(behind) = behind.get_mut(&tenant_id)
                        && behind.failures >= FAILURES
                    {
                        behind.leave(ids);
                        continue;
                    }
                    let result = match tenants.open_other_tenant(tenant_id, &self.reason).await {
                        Ok(context) => self.call(&context, ids, before).await,
                        // Khách không còn trong sổ (dòng sót trên database): bỏ qua, không xoá thẳng — chỉ module (ở khách của
                        // dòng) biết phải dọn gì kèm theo (nội dung file ở nơi lưu…). Lượt sau đi tiếp sau ID cuối.
                        Err(error) if error.kind() == ErrorKind::NotFound => {
                            missing.insert(tenant_id);
                            tracing::warn!(tenant = %tenant_id, rows = ids.len(), "trashed rows of a tenant missing from the registry left in place");
                            break;
                        }
                        Err(error) => Err(Missed { error, slow: false }),
                    };
                    // Lỗi của một khách (nơi lưu hỏng…) không chặn khách khác; job báo lỗi ở cuối để chạy lại.
                    let Err(Missed { error, slow }) = result else { continue };
                    tracing::warn!(tenant = %tenant_id, code = error.code(), "purging the trash of a tenant failed");
                    failure.get_or_insert(error);
                    let behind = behind.entry(tenant_id).or_default();
                    // Hỏng mà chậm thì gác khách đó ngay: thử thêm hai lần nữa là các khách sau chờ thêm chừng ấy.
                    behind.failures += if slow { FAILURES } else { 1 };
                    behind.leave(ids);
                    // Nhớ ngay từ lần hỏng đầu, không chờ đủ ba: khách ít dòng không bao giờ đủ ba lần trong một lượt.
                    self.aside().insert(tenant_id);
                }
            }
            if !full {
                break;
            }
        }
        // Khách được nhớ mà không còn dòng quá hạn nào: quên đi.
        self.aside().retain(|tenant_id| behind.contains_key(tenant_id));
        // Khách nào cũng đã tới lượt: quay lại các khách có lần dọn hỏng. Bắt đầu từ một khách ngẫu nhiên: lượt bị cắt vì
        // hết giờ (`TIME_LIMIT`) thì lần sau không bỏ đúng những khách đó nữa.
        let mut behind: Vec<(TenantId, Behind)> = behind.into_iter().collect();
        let first = random_below(behind.len());
        behind.rotate_left(first);
        for (tenant_id, behind) in behind {
            let walked = match tenants.open_other_tenant(tenant_id, &self.reason).await {
                Ok(context) => self.walk(&context, behind.start(), before).await,
                // Khách được nhớ từ lượt trước nay không còn trong sổ: như ở vòng trên, để nguyên dòng, không phải lỗi.
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    tracing::warn!(tenant = %tenant_id, "trashed rows of a tenant missing from the registry left in place");
                    Ok(())
                }
                Err(error) => Err(error),
            };
            if let Err(error) = walked {
                tracing::warn!(tenant = %tenant_id, code = error.code(), "some trashed rows of a tenant are left for the next run");
                failure.get_or_insert(error);
            } else {
                self.aside().remove(&tenant_id);
            }
        }
        failure.map_or(Ok(()), Err)
    }
}
