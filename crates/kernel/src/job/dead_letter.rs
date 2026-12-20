//! The dead-letter queue of a tenant over REST and MCP: module jobs that failed for good (`<module>_jobs` rows with
//! `failed_at`) and event deliveries that failed for good (`kernel_event_deliveries` rows with `failed_at`: one
//! subscribing module never got one event). List them, fix the cause, then queue them again.
//!
//! - `GET /api/v1/kernel/dead-letter/jobs?module=…` (`kernel.jobs.read`),
//!   `POST /api/v1/kernel/dead-letter/jobs/{module}/{id}/retry` (`kernel.jobs.manage`, event `kernel.job_retried`);
//! - `GET /api/v1/kernel/dead-letter/events` (`kernel.jobs.read`),
//!   `POST /api/v1/kernel/dead-letter/events/{id}/retry` (`kernel.jobs.manage`, event
//!   `kernel.event_delivery_retried`).
//!
//! Everything is within the caller's tenant (`tenant.db()`): staff of the platform tenant reach another tenant with
//! the `Autoxide-Tenant` header. Jobs of a whole database (no tenant) stay with the operator's CLI
//! (`autoxide jobs failed` / `retry`). The REST handlers (`rest`) and the MCP tools (`tools`) call this service.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use sea_orm::sea_query::ExprTrait as _;
use sea_orm::sea_query::{Alias, Expr, Query};

use crate::access::Principal;
use crate::db::Queries as _;
use crate::error::{Error, FieldError};
use crate::event::deliveries::DeliveryRow;
use crate::event::{Actor, EventInfo, Outbox};
use crate::job::backlog::BacklogModules;
use crate::job::runs::{JOBS_MANAGE, JOBS_READ, JobRuns};
use crate::pagination::{Page, PageRequest};
use crate::tenancy::TenantContext;
use crate::time::Timestamp;

mod rest;
mod tools;

pub(crate) use rest::routes;
pub(crate) use tools::tools;

/// Event: a staff member queued a failed event delivery again.
pub(crate) const DELIVERY_RETRIED: EventInfo = EventInfo::of::<EventDeliveryRetried>(
    "A failed event delivery to one module was put back in the queue.",
);

/// Payload of `kernel.event_delivery_retried`.
#[derive(Debug, Serialize, ToSchema)]
struct EventDeliveryRetried {
    /// The module that emitted the event.
    module: String,
    event_id: Uuid,
    /// The module that will receive it again.
    subscriber: String,
}

impl crate::event::Event for EventDeliveryRetried {
    const NAME: &'static str = "kernel.event_delivery_retried";
}

/// A module job that failed for good.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct DeadJobView {
    /// The module whose queue holds the job.
    #[schema(example = "mail")]
    pub module: String,
    pub id: Uuid,
    #[schema(example = "mail.send")]
    pub kind: String,
    /// How many times it ran.
    pub attempts: i32,
    pub max_attempts: i32,
    /// The error of its last run.
    pub last_error: Option<String>,
    pub failed_at: Timestamp,
    pub created_at: Timestamp,
}

/// A module job queued again.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct RequeuedJob {
    #[schema(example = "mail")]
    pub module: String,
    pub id: Uuid,
    #[schema(example = "mail.send")]
    pub kind: String,
}

/// An event that one subscribing module never got.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct DeadDeliveryView {
    /// Id of the delivery (to retry it).
    pub id: Uuid,
    /// The module that emitted the event.
    #[schema(example = "notes")]
    pub module: String,
    pub event_id: Uuid,
    /// The module that did not get it.
    #[schema(example = "audit")]
    pub subscriber: String,
    pub attempts: i32,
    /// The error of the last attempt.
    pub last_error: Option<String>,
    /// `null` once queued again.
    pub failed_at: Option<Timestamp>,
    pub created_at: Timestamp,
}

impl From<DeliveryRow> for DeadDeliveryView {
    fn from(row: DeliveryRow) -> Self {
        DeadDeliveryView {
            id: row.id,
            module: row.module,
            event_id: row.event_id,
            subscriber: row.subscriber,
            attempts: row.attempts,
            last_error: row.last_error,
            failed_at: row.failed_at,
            created_at: row.created_at,
        }
    }
}

/// Which failed event deliveries.
#[derive(Debug, Default, Clone)]
pub(crate) struct DeliveryFilter {
    /// Only events emitted by this module.
    pub module: Option<String>,
    /// Only deliveries to this module.
    pub subscriber: Option<String>,
}

/// The dead-letter service.
#[derive(Clone)]
pub(crate) struct DeadLetter {
    outbox: Outbox,
    /// Modules with a job queue (filled once every module started).
    modules: BacklogModules,
    runs: JobRuns,
}

fn dead_job_not_found(module: &str, id: Uuid) -> Error {
    Error::not_found(
        "kernel.dead_job_not_found",
        "Module `{module}` has no job `{id}` that failed for good; list them with `GET \
         /api/v1/kernel/dead-letter/jobs?module={module}`.",
    )
    .with_param("module", module.to_owned())
    .with_param("id", id)
}

fn dead_delivery_not_found(id: Uuid) -> Error {
    Error::not_found(
        "kernel.dead_delivery_not_found",
        "There is no failed event delivery `{id}`; list them with `GET /api/v1/kernel/dead-letter/events`.",
    )
    .with_param("id", id)
}

/// Trims a filter; empty means no filter.
fn trimmed(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// The columns of a dead job read for the list.
const JOB_COLUMNS: [&str; 7] =
    ["id", "kind", "attempts", "max_attempts", "last_error", "failed_at", "created_at"];

impl DeadLetter {
    pub(crate) fn new(outbox: Outbox, modules: BacklogModules) -> Self {
        DeadLetter { runs: JobRuns::new(outbox.clone()), outbox, modules }
    }

    /// `module`, when it is a module with a job queue; otherwise the field problem.
    fn job_module(&self, module: Option<&str>) -> Result<&'static str, FieldError> {
        let known = self.modules.job_modules().unwrap_or_default();
        let Some(module) = trimmed(module) else {
            return Err(FieldError::new("module", "required", "is required"));
        };
        known.iter().copied().find(|known| *known == module).ok_or_else(|| {
            FieldError::new("module", "unknown", "must be a module with a job queue: {modules}")
                .with_param("modules", known.join(", "))
        })
    }

    /// One page of the jobs of `module` that failed for good, newest first unless `order=asc`. `page` is the paging
    /// request as the caller sent it: its problems and those of the filters are reported together, once.
    pub(crate) async fn jobs(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        module: Option<&str>,
        kind: Option<&str>,
        page: Result<PageRequest, Error>,
    ) -> Result<Page<DeadJobView>, Error> {
        principal.require(&JOBS_READ)?;
        let module = self.job_module(module);
        let problems = module.as_ref().err().cloned().into_iter().collect();
        let page = crate::pagination::with_filter_problems(problems, page)?;
        let module = module.map_err(|problem| Error::validation(vec![problem]))?;
        let mut select = Query::select();
        select
            .columns(JOB_COLUMNS)
            .from(Alias::new(crate::job::table_name(module)))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
            .and_where(Expr::col(Alias::new("completed_at")).is_null())
            .and_where(Expr::col(Alias::new("failed_at")).is_not_null());
        // Job ẩn khỏi nhân sự của khách (thư mà người gửi giấu người nhận…): không liệt kê, không đếm.
        let read = tenant.db().read();
        if let Some(visible) = crate::job::migration::visible(
            tenant.database().fresh_connection(),
            &crate::job::table_name(module),
        )
        .await?
        {
            select.cond_where(visible);
        }
        if let Some(kind) = trimmed(kind) {
            select.and_where(Expr::col(Alias::new("kind")).eq(kind));
        }
        // Index `<module>_jobs_dead_letter_idx` `(tenant_id, id) WHERE failed_at IS NOT NULL AND completed_at IS NULL`
        // (nâng cấp bảng phụ `h0001_jobs_dead_letter_idx` của kernel, `migration::helpers`): đúng các job hỏng của khách,
        // sẵn thứ tự id cho keyset; điều kiện của index phải có nguyên văn trong `WHERE` ở trên để SQLite dùng được.
        let rows = crate::pagination::fetch_statement_page(
            select,
            Alias::new("id"),
            |row| Ok(row.try_get("", "id")?),
            &page,
            &crate::db::Via::of(&read),
        )
        .await?;
        crate::pagination::try_map_page(rows, |row| {
            Ok(DeadJobView {
                module: module.to_owned(),
                id: row.try_get("", "id")?,
                kind: row.try_get("", "kind")?,
                attempts: row.try_get("", "attempts")?,
                max_attempts: row.try_get("", "max_attempts")?,
                last_error: row.try_get("", "last_error")?,
                failed_at: row.try_get("", "failed_at")?,
                created_at: row.try_get("", "created_at")?,
            })
        })
    }

    /// Queues the job `id` of `module` that failed for good again, as new; its tracking row (if any) goes back to
    /// `queued`. Event `kernel.job_retried`.
    pub(crate) async fn retry_job(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        module: &str,
        id: Uuid,
    ) -> Result<RequeuedJob, Error> {
        principal.require(&JOBS_MANAGE)?;
        let module = self.job_module(Some(module)).map_err(|_| dead_job_not_found(module, id))?;
        // Đọc trước khi mở transaction ghi (trên SQLite chỉ một kết nối ghi).
        let visible = crate::job::migration::visible(
            tenant.database().fresh_connection(),
            &crate::job::table_name(module),
        )
        .await?;
        let transaction = tenant.db().begin_write().await?;
        let mut select = Query::select()
            .column(Alias::new("kind"))
            .from(Alias::new(crate::job::table_name(module)))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
            .and_where(Expr::col(Alias::new("id")).eq(id))
            .and_where(Expr::col(Alias::new("failed_at")).is_not_null())
            .to_owned();
        // Job ẩn: như không có (404), cùng câu với job không tồn tại.
        if let Some(visible) = visible {
            select.cond_where(visible);
        }
        let row = {
            use sea_orm::ConnectionTrait as _;
            crate::db::Via::of(&transaction).query_one(&select).await?
        };
        let Some(row) = row else {
            transaction.rollback().await?;
            return Err(dead_job_not_found(module, id));
        };
        let kind: String = row.try_get("", "kind")?;
        // Cùng luật với `JobRuns::retry`: người chỉ có `kernel.jobs.manage` chạy lại được job mình thấy (job của chính
        // mình); job khác trả 404 như không có.
        if !crate::job::runs::may_see(
            principal,
            crate::job::runs::requested_by(&transaction, id).await?,
        ) {
            transaction.rollback().await?;
            return Err(dead_job_not_found(module, id));
        }
        // Hai lần chạy lại cùng lúc: lệnh `UPDATE … WHERE failed_at IS NOT NULL` của lần sau không còn dòng nào.
        if !crate::job::runs::requeue(&transaction, tenant, module, id).await? {
            transaction.rollback().await?;
            return Err(crate::job::runs::job_not_failed(id));
        }
        self.runs
            .record_retried(
                &transaction,
                tenant,
                Actor::from(principal),
                id,
                module.to_owned(),
                kind.clone(),
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(module, job_id = %id, "failed job queued again");
        Ok(RequeuedJob { module: module.to_owned(), id, kind })
    }

    /// One page of the event deliveries that failed for good, newest first unless `order=asc`.
    pub(crate) async fn deliveries(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &DeliveryFilter,
        page: Result<PageRequest, Error>,
    ) -> Result<Page<DeadDeliveryView>, Error> {
        principal.require(&JOBS_READ)?;
        let page = crate::pagination::with_filter_problems(Vec::new(), page)?;
        let read = tenant.db().read();
        // Index từng phần `kernel_event_deliveries_dead_page_idx` (tenant_id, id) trên đúng các dòng hỏng hẳn.
        let mut find = read
            .find::<DeliveryRow>()
            .filter(DeliveryRow::FAILED_AT.is_not_null())
            .filter(DeliveryRow::DELIVERED_AT.is_null());
        if let Some(module) = trimmed(filter.module.as_deref()) {
            find = find.filter(DeliveryRow::MODULE.eq(module.to_owned()));
        }
        if let Some(subscriber) = trimmed(filter.subscriber.as_deref()) {
            find = find.filter(DeliveryRow::SUBSCRIBER.eq(subscriber.to_owned()));
        }
        Ok(find.page(DeliveryRow::ID, &page).await?.map(DeadDeliveryView::from))
    }

    /// Queues the failed event delivery `id` again (from its first attempt). Event `kernel.event_delivery_retried`.
    pub(crate) async fn retry_delivery(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<DeadDeliveryView, Error> {
        principal.require(&JOBS_MANAGE)?;
        // Lần giao event không có người yêu cầu: chỉ người thấy được hàng dead-letter (`kernel.jobs.read`) chạy lại.
        if !crate::job::runs::may_see(principal, None) {
            return Err(dead_delivery_not_found(id));
        }
        let transaction = tenant.db().begin_write().await?;
        // Một câu `UPDATE … RETURNING` với điều kiện "còn hỏng": hai lần chạy lại cùng lúc thì lần sau không thấy dòng.
        let updated = transaction
            .update::<DeliveryRow>()
            .set(DeliveryRow::FAILED_AT, None)
            .set(DeliveryRow::ATTEMPTS, 0)
            .set(DeliveryRow::NEXT_ATTEMPT_AT, Timestamp::now())
            .set(DeliveryRow::CLAIMED_UNTIL, None)
            .filter(DeliveryRow::ID.eq(id))
            .filter(DeliveryRow::FAILED_AT.is_not_null())
            .filter(DeliveryRow::DELIVERED_AT.is_null())
            .returning()
            .await?
            .into_iter()
            .next();
        let Some(row) = updated else {
            transaction.rollback().await?;
            return Err(dead_delivery_not_found(id));
        };
        let event = EventDeliveryRetried {
            module: row.module.clone(),
            event_id: row.event_id,
            subscriber: row.subscriber.clone(),
        };
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                Some(format!("kernel.event_delivery:{id}")),
                &event,
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(delivery_id = %id, subscriber = %row.subscriber, "failed event delivery queued again");
        Ok(row.into())
    }
}
