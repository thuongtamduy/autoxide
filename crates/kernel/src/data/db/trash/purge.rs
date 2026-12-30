//! Emptying the trash after the retention period: one schedule per module that has a trash, one job per database,
//! each row purged in its own tenant by the module.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use uuid::Uuid;

use super::{DELETED_AT, SoftDelete, Trashed};
use crate::config::{ConfigReader, Invalid, Setting};
use crate::db::{Col, Queries as _, Record, Tenant, TenantKey};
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
/// How long one run may take: it goes on until every row past its retention was offered to the module, except
/// those of a tenant it left alone ([`FAILURES`]).
const TIME_LIMIT: std::time::Duration = std::time::Duration::from_secs(3600);
/// Failed batches after which a run leaves a tenant alone: its file storage may be down, and the others wait.
const FAILURES: usize = 3;

/// What a module does to delete trashed rows for good, in their tenant: the same as its "delete for good" endpoint
/// (events, files in storage, quota, links). Registered through [`Trash::purge_job`].
//
// `#[async_trait]`: Rust chưa cho gọi hàm `async` của trait qua `dyn Trait`.
#[async_trait::async_trait]
pub trait Purge: Send + Sync {
    /// Deletes for good the rows `ids` of `tenant` that are still in the trash and were trashed before
    /// `trashed_before` (check both inside the write transaction: a row may have been restored, or trashed again,
    /// since the job read it). Called again with the same rows after an error: purging must tolerate it.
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
        Trash { retention, tenants: Some(tenants) }
    }

    /// A standalone `Trash` (the default 30 days), for module tests that build their service by hand. Its purge
    /// job cannot open tenants: register the job from `StartContext` (`context.kernel::<Trash>()`).
    pub fn standalone() -> Self {
        Trash { retention: Duration::from_days(DEFAULT_RETENTION_DAYS), tenants: None }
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
    /// however many rows the others have; a tenant whose purge keeps failing is left alone until the next run. Rows of a
    /// tenant missing from the registry are left in place with a warning: only the module, in the row's tenant, knows
    /// what goes with a row (content in storage…).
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
            tenants: self.tenants.clone(),
            reason,
            purge,
            _marker: std::marker::PhantomData,
        };
        JobRegistration::new(kind, Arc::new(job)).timeout(TIME_LIMIT)
    }
}

struct PurgeJob<R> {
    retention: Duration,
    tenants: Option<TenantDirectory>,
    reason: CrossTenant,
    purge: Arc<dyn Purge>,
    _marker: std::marker::PhantomData<fn() -> R>,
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
        let mut after: Option<Uuid> = None;
        let mut failure = None;
        let mut failures: HashMap<TenantId, usize> = HashMap::new();
        let read = sweep.read();
        // Đi hết mọi dòng quá hạn, không đặt trần số dòng mỗi lượt: dòng đọc theo id, nên có trần thì khách có nhiều dòng cũ
        // (nhất là dòng xoá không được, còn nguyên ở lượt sau) chiếm hết lượt và khách đứng sau không bao giờ được dọn.
        loop {
            // tenant-scope: job dọn thùng rác của cả database (một job mỗi database), xoá ở đúng khách của từng dòng.
            let mut find = read.find::<R>().only_deleted().filter(deleted_at.lt(Some(before)));
            if let Some(after) = after {
                find = find.filter(id.gt(after));
            }
            let rows = find.order_asc(id).limit(BATCH).select((tenant_id, id)).all().await?;
            let full = rows.len() as u64 == BATCH;
            after = rows.last().map(|(_, id)| *id).or(after);
            let mut by_tenant: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
            for (tenant, row) in rows {
                by_tenant.entry(tenant.as_uuid()).or_default().push(row);
            }
            for (tenant, ids) in by_tenant {
                let tenant_id = TenantId::from_uuid(tenant);
                if failures.get(&tenant_id).is_some_and(|times| *times >= FAILURES) {
                    continue;
                }
                let result = match tenants.open_other_tenant(tenant_id, &self.reason).await {
                    Ok(context) => self.purge.purge(&context, &ids, before).await,
                    // Khách không còn trong sổ (dòng sót trên database): bỏ qua, không xoá thẳng — chỉ module (ở khách của
                    // dòng) biết phải dọn gì kèm theo (nội dung file ở nơi lưu…). Lượt sau đi tiếp sau ID cuối.
                    Err(error) if error.kind() == ErrorKind::NotFound => {
                        failures.insert(tenant_id, FAILURES);
                        tracing::warn!(tenant = %tenant_id, rows = ids.len(), "trashed rows of a tenant missing from the registry left in place");
                        Ok(())
                    }
                    Err(error) => Err(error),
                };
                // Lỗi của một khách (nơi lưu hỏng…) không chặn khách khác; job báo lỗi ở cuối để chạy lại.
                if let Err(error) = result {
                    tracing::warn!(tenant = %tenant_id, code = error.code(), "purging the trash of a tenant failed");
                    *failures.entry(tenant_id).or_default() += 1;
                    failure.get_or_insert(error);
                }
            }
            if !full {
                break;
            }
        }
        failure.map_or(Ok(()), Err)
    }
}
