//! The personal data in approval requests: the `details` of an agent's command may name people (recipients, copies…),
//! and so may the `reason` a person typed. They are kept [`DETAILS_RETENTION_DAYS`] days after the request expired (the
//! tenant's cleanup job, queued with its first request, clears them each day). The details are cleared at once when the
//! account of the person who asked, or of a person they name by id, is deleted, and included in those people's data
//! export. People without an account: `people.rs`.
//
// Vì sao chỉ xoá `details` và lý do (không xoá cả dòng): dòng còn lại (lệnh, ai xin, ai duyệt, lúc nào) không mang dữ
// liệu cá nhân ngoài ID (`summary` che email / số điện thoại trong đường dẫn) và là dấu vết bảo mật của việc duyệt.
//
// Vì sao job theo khách tự hoãn (như dọn lượt nhập) thay vì lịch quét mọi khách: không cần lý do xuyên khách, khách
// chưa từng có agent xin duyệt không có job nào, và job không bao giờ "xong" nên yêu cầu tạo đúng lúc job kết thúc không
// bị bỏ sót.

use super::*;
use crate::event::{Delivered, EventHandler};
use crate::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use crate::privacy::{DataCategory, Keep, PeoplePage, PersonalData, RetentionPolicy};

/// The tenant's cleanup job of old details.
pub(crate) const CLEAN_APPROVALS: &str = "kernel.clean_approvals";

/// Days the details of a request and the reason of its rejection are kept after it expired.
pub(crate) const DETAILS_RETENTION_DAYS: u32 = 30;

/// Rows cleared per pass, and passes per run (what is left waits for the next day).
const BATCH: u64 = 500;
const PASSES: usize = 20;

/// How long the job waits between two cleanups.
const EVERY: std::time::Duration = std::time::Duration::from_secs(24 * 3600);

/// Payload of `kernel.clean_approvals` (nothing: the job works on its tenant).
#[derive(Debug, Default, Serialize, Deserialize)]
struct CleanTenantApprovals {}

impl Job for CleanTenantApprovals {
    const KIND: &'static str = CLEAN_APPROVALS;
}

/// Queues the tenant's cleanup (an agent's request was recorded, or a reason typed), unless it is already waiting.
pub(super) async fn queue_cleanup<E: crate::db::Executor>(
    connection: &E,
    tenant: &TenantContext,
) -> Result<(), Error> {
    let options = EnqueueOptions::default()
        .run_at(Timestamp::now() + crate::time::Duration::from_std(EVERY))
        .unique_while_pending(CLEAN_APPROVALS);
    JobQueue::new(crate::builtin::NAME)
        .enqueue(connection, tenant, &CleanTenantApprovals::default(), options)
        .await?;
    Ok(())
}

/// The retention entry of the details.
pub(crate) fn retention_policy() -> RetentionPolicy {
    RetentionPolicy::new(
        "kernel.approval_details",
        "What a command an AI agent asked to run contains (its query and body fields, secrets masked: recipients, \
         copies, ids…), shown to the people who decide, and why it was rejected. Cleared 30 days after the request \
         expired; the content at once when the account of the person who asked, or of a person it names, is deleted, \
         or when a person it names by email address, phone number or record is erased.",
        DataCategory::Basic,
        Keep::Days(DETAILS_RETENTION_DAYS),
    )
}

/// The cleanup job: clears the tenant's details and reasons of requests that expired more than [`DETAILS_RETENTION_DAYS`] days
/// ago, then puts itself off for a day.
pub(crate) struct CleanApprovals;

#[async_trait::async_trait]
impl JobHandler for CleanApprovals {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("an approval cleanup without a tenant"))?;
        let before =
            Timestamp::now() - SignedDuration::from_hours(24 * i64::from(DETAILS_RETENTION_DAYS));
        let mut cleared = 0;
        for _ in 0..PASSES {
            let old = SqlQuery::select()
                .column(Alias::new("id"))
                .from(Alias::new(TABLE))
                .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
                .cond_where(
                    Condition::any()
                        .add(Expr::col(Alias::new("details")).is_not_null())
                        .add(Expr::col(Alias::new("reason")).is_not_null()),
                )
                .and_where(Expr::col(Alias::new("expires_at")).lt(before))
                .limit(BATCH)
                .to_owned();
            let update = SqlQuery::update()
                .table(Alias::new(TABLE))
                .value(Alias::new("details"), Option::<String>::None)
                .value(Alias::new("reason"), Option::<String>::None)
                .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
                .and_where(Expr::col(Alias::new("id")).in_subquery(old))
                .to_owned();
            let done = tenant.database().write().execute(&update).await?.rows_affected();
            cleared += done;
            if done < BATCH {
                break;
            }
        }
        if cleared > 0 {
            tracing::info!(tenant_id = %tenant.id(), cleared, "details of old approval requests cleared");
        }
        // Không bao giờ xong: hoãn tới ngày mai (không tính lượt thử, không vào dead-letter).
        Err(crate::job::defer::Deferred::by(EVERY).into())
    }
}

/// The kernel's part for one user, `inner` (the interface flags) with the approval requests that person's agents
/// raised, exported under `approval_requests`, and those of others that name them by id, under
/// `approval_requests_about`; on account deletion the details of both are cleared and the commands that have not run
/// expire (on redelivery there is nothing left to change).
pub(crate) struct WithApprovals<T>(pub(crate) Arc<T>);

#[async_trait::async_trait]
impl<T: EventHandler + 'static> EventHandler for WithApprovals<T> {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        self.0.handle(event).await?;
        let Some(user_id) = crate::privacy::deleted_user(event) else { return Ok(()) };
        let update = SqlQuery::update()
            .table(Alias::new(TABLE))
            .value(Alias::new("details"), Option::<String>::None)
            .and_where(Expr::col(Alias::new("tenant_id")).eq(event.tenant.id().as_uuid()))
            .and_where(Expr::col(Alias::new("requested_by")).eq(user_id))
            .and_where(Expr::col(Alias::new("details")).is_not_null())
            .to_owned();
        let cleared = event.tenant.database().write().execute(&update).await?.rows_affected();
        // Lệnh agent của người đó chưa chạy (còn chờ, hay đã duyệt): không còn ai đứng sau, và người duyệt không còn thấy nội dung — hết hạn luôn.
        let expire = SqlQuery::update()
            .table(Alias::new(TABLE))
            .value(Alias::new("status"), "expired")
            .and_where(Expr::col(Alias::new("tenant_id")).eq(event.tenant.id().as_uuid()))
            .and_where(Expr::col(Alias::new("requested_by")).eq(user_id))
            .and_where(Expr::col(Alias::new("status")).is_in(["pending", "approved"]))
            .and_where(Expr::col(Alias::new("kind")).is_null())
            .to_owned();
        let expired = event.tenant.database().write().execute(&expire).await?.rows_affected();
        // Lệnh của agent người khác nêu ID người đó (gán việc, đổi quyền cho họ).
        let named = people::forget(&event.tenant, &mention::Person::Id(user_id)).await?;
        tracing::info!(user_id = %user_id, cleared, expired, named, "approval requests of a deleted user cleared");
        Ok(())
    }
}

#[async_trait::async_trait]
impl<T: PersonalData + 'static> PersonalData for WithApprovals<T> {
    async fn export(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<serde_json::Value, Error> {
        let mut part = self.0.export(tenant, user_id).await?;
        let select = SqlQuery::select()
            .columns(DETAILED)
            .from(Alias::new(TABLE))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
            .and_where(Expr::col(Alias::new("requested_by")).eq(user_id))
            .order_by(Alias::new("id"), Order::Asc)
            .to_owned();
        let rows = tenant.database().read().query_all(&select).await?;
        let requests = rows.iter().map(view).collect::<Result<Vec<_>, _>>()?;
        let requests = serde_json::to_value(requests).map_err(Error::internal)?;
        let serde_json::Value::Object(object) = &mut part else {
            return Err(Error::internal("the kernel's personal data part is not a JSON object"));
        };
        object.insert("approval_requests".to_owned(), requests);
        let about = people::about(tenant, &mention::Person::Id(user_id), Some(user_id)).await?;
        object.insert("approval_requests_about".to_owned(), about.into());
        Ok(part)
    }

    /// Whoever asked for something the handler above still has to clear or expire; not the rows it is done with, nor the
    /// people other requests name (`people.rs`: found by reading the content, so only when something else lists them).
    async fn people(&self, tenant: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
        let asker = || Expr::col(Alias::new("requested_by"));
        let open = Condition::all()
            .add(Expr::col(Alias::new("status")).is_in(["pending", "approved"]))
            .add(Expr::col(Alias::new("kind")).is_null());
        let select = SqlQuery::select()
            .column(Alias::new("requested_by"))
            .from(Alias::new(TABLE))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
            .and_where(asker().gt(page.after()))
            .cond_where(
                Condition::any().add(Expr::col(Alias::new("details")).is_not_null()).add(open),
            )
            .group_by_col(Alias::new("requested_by"))
            .order_by(Alias::new("requested_by"), Order::Asc)
            .limit(page.limit())
            .to_owned();
        let rows = tenant.database().write().query_all(&select).await?;
        let asked =
            rows.iter().map(|row| row.try_get("", "requested_by")).collect::<Result<_, _>>()?;
        Ok(page.merge([self.0.people(tenant, page).await?, asked]))
    }
}
