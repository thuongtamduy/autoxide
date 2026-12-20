//! The service of tracked jobs: the REST handlers and the MCP tools call exactly these functions, with the same
//! checks. Every statement goes through `tenant.db()`, so it is filtered by the caller's tenant.

use uuid::Uuid;

use super::{JOBS_MANAGE, JOBS_READ, JobRetried, JobRunRow, JobRunView};
use crate::access::Principal;
use crate::db::{Queries as _, TenantTx};
use crate::error::{Error, FieldError};
use crate::event::{Actor, Outbox};
use crate::pagination::{Page, PageRequest};
use crate::tenancy::TenantContext;
use crate::time::Timestamp;

/// The statuses of a tracked job.
const STATUSES: [&str; 4] = ["queued", "running", "succeeded", "failed"];

/// Which tracked jobs to list.
#[derive(Debug, Default, Clone)]
pub(crate) struct JobFilter {
    /// Only jobs with this status.
    pub status: Option<String>,
    /// Only jobs of this kind.
    pub kind: Option<String>,
}

/// Tracked jobs of a tenant: list, read, run a failed one again.
#[derive(Clone)]
pub(crate) struct JobRuns {
    outbox: Outbox,
}

pub(crate) fn job_not_found(id: Uuid) -> Error {
    Error::not_found("kernel.job_not_found", "There is no job `{id}`.").with_param("id", id)
}

pub(crate) fn job_not_failed(id: Uuid) -> Error {
    Error::conflict(
        "kernel.job_not_failed",
        "Job `{id}` has not failed; only failed jobs run again.",
    )
    .with_param("id", id)
}

/// Trims a filter; empty means no filter.
fn trimmed(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

impl JobRuns {
    pub(crate) fn new(outbox: Outbox) -> Self {
        JobRuns { outbox }
    }

    /// Whether `principal` sees `row`: their own job, or any job with `kernel.jobs.read`.
    fn may_see(principal: &Principal, row: &JobRunRow) -> bool {
        may_see(principal, row.requested_by)
    }

    /// One page of the jobs `principal` sees, newest first unless `order=asc`. `page` is the paging request as the
    /// caller sent it: its problems and those of `filter` are reported together, once.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &JobFilter,
        page: Result<PageRequest, Error>,
    ) -> Result<Page<JobRunView>, Error> {
        let mut problems = Vec::new();
        let status = trimmed(filter.status.as_deref());
        if status.is_some_and(|status| !STATUSES.contains(&status)) {
            problems.push(FieldError::new(
                "status",
                "invalid",
                "must be `queued`, `running`, `succeeded` or `failed`",
            ));
        }
        let page = crate::pagination::with_filter_problems(problems, page)?;
        let read = tenant.db().read();
        let mut find = read.find::<JobRunRow>();
        // Không có `kernel.jobs.read`: chỉ job của chính mình (index `(tenant_id, requested_by, id)`).
        if principal.require(&JOBS_READ).is_err() {
            find = find.filter(JobRunRow::REQUESTED_BY.eq(Some(principal.user_id())));
        }
        if let Some(status) = status {
            find = find.filter(JobRunRow::STATUS.eq(status.to_owned()));
        }
        if let Some(kind) = trimmed(filter.kind.as_deref()) {
            find = find.filter(JobRunRow::KIND.eq(kind.to_owned()));
        }
        // Keyset theo id: index (tenant_id, id), (tenant_id, requested_by, id), (tenant_id, status, id),
        // (tenant_id, kind, id).
        Ok(find.page(JobRunRow::ID, &page).await?.map(JobRunView::from))
    }

    /// Job `id`, if `principal` sees it; otherwise 404 as if it did not exist (its existence is not disclosed).
    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<JobRunView, Error> {
        // Gọi ngay sau khi tạo / đặt lại job (xuất, thao tác hàng loạt, chạy lại): `read_latest` thấy bản vừa commit,
        // bản sao đọc còn trễ thì không — trả 404 cho chính job vừa tạo.
        let row = tenant
            .db()
            .read_latest()
            .find::<JobRunRow>()
            .filter(JobRunRow::ID.eq(id))
            .one()
            .await?;
        row.filter(|row| Self::may_see(principal, row))
            .map(JobRunView::from)
            .ok_or_else(|| job_not_found(id))
    }

    /// Puts failed job `id` back in the queue, as new (`kernel.jobs.manage`), with event `kernel.job_retried`.
    pub(crate) async fn retry(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<JobRunView, Error> {
        principal.require(&JOBS_MANAGE)?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng trong transaction ghi: hai lần chạy lại cùng lúc thì lần sau thấy `queued` và trả 409.
        let row = transaction
            .find::<JobRunRow>()
            .filter(JobRunRow::ID.eq(id))
            .for_update()
            .one()
            .await?
            .filter(|row| Self::may_see(principal, row))
            .ok_or_else(|| job_not_found(id))?;
        // Dòng theo dõi của job ẩn khỏi nhân sự của khách (`track` từ chối, nhưng dòng có thể có từ trước): như không có.
        let table = crate::job::table_name(&row.module);
        let via = crate::db::Via::of(&transaction);
        let hidden = crate::job::migration::is_hidden(
            tenant.database(),
            &via,
            &table,
            tenant.id().as_uuid(),
            id,
        );
        if hidden.await? {
            transaction.rollback().await?;
            return Err(job_not_found(id));
        }
        if row.status != "failed" || !requeue(&transaction, tenant, &row.module, id).await? {
            transaction.rollback().await?;
            return Err(job_not_failed(id));
        }
        self.record_retried(&transaction, tenant, Actor::from(principal), id, row.module, row.kind)
            .await?;
        transaction.commit().await?;
        self.get(tenant, principal, id).await
    }

    /// Records `kernel.job_retried` for job `id` in `transaction`, by `actor` (the caller; the system for the
    /// `autoxide jobs retry` command).
    pub(crate) async fn record_retried(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
        module: String,
        kind: String,
    ) -> Result<(), Error> {
        self.outbox
            .record(
                transaction,
                tenant,
                actor,
                Some(format!("kernel.job:{id}")),
                &JobRetried { module, kind },
            )
            .await
    }
}

/// Whether `principal` sees a job requested by `requested_by`: `kernel.jobs.read`, or a job it asked for itself. REST,
/// MCP and the dead-letter queue check the same rule before a retry, so one path cannot do what another refuses.
pub(crate) fn may_see(principal: &Principal, requested_by: Option<Uuid>) -> bool {
    requested_by == Some(principal.user_id()) || principal.require(&JOBS_READ).is_ok()
}

/// Who asked for job `id`, from its tracking row in `transaction`; `None` when the job is not tracked.
pub(crate) async fn requested_by(transaction: &TenantTx, id: Uuid) -> Result<Option<Uuid>, Error> {
    let row = transaction.find::<JobRunRow>().filter(JobRunRow::ID.eq(id)).one().await?;
    Ok(row.and_then(|row| row.requested_by))
}

/// Puts the failed job `id` of `module` (of `tenant`) back in the queue, as new, and its tracking row (if any) back
/// to `queued`, in `transaction`. `false` when `module` has no failed job `id` of this tenant.
pub(crate) async fn requeue(
    transaction: &TenantTx,
    tenant: &TenantContext,
    module: &str,
    id: Uuid,
) -> Result<bool, Error> {
    let queue = crate::db::Via::of(transaction);
    if !crate::job::queue::retry(&queue, module, id, Some(tenant.id())).await? {
        return Ok(false);
    }
    transaction
        .update::<JobRunRow>()
        .set(JobRunRow::STATUS, "queued".to_owned())
        .set(JobRunRow::ERROR, None)
        .set(JobRunRow::FINISHED_AT, None)
        .set(JobRunRow::UPDATED_AT, Timestamp::now())
        .filter(JobRunRow::ID.eq(id))
        .exec()
        .await?;
    Ok(true)
}
