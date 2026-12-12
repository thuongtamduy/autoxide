//! The personal data in approval requests: the `details` of an agent's command may name people (recipients, copies…).
//! They are kept [`DETAILS_RETENTION_DAYS`] days after the request expired (a daily job clears them on every
//! database), cleared at once when the account of the person who asked is deleted, and included in that person's
//! data export (they wrote the command).
//
// Vì sao chỉ xoá `details` (không xoá cả dòng): dòng còn lại (lệnh, ai xin, ai duyệt, lúc nào) không mang dữ liệu cá
// nhân ngoài ID và là dấu vết bảo mật của việc duyệt; người nhận / bcc… chỉ nằm trong `details`.

use super::*;
use crate::event::{Delivered, EventHandler};
use crate::job::{JobContext, JobHandler, Schedule};
use crate::privacy::{DataCategory, Keep, PersonalData, RetentionPolicy};
use crate::tenancy::CrossTenant;

/// The daily job that clears old details.
pub(crate) const CLEAN_APPROVALS: &str = "kernel.clean_approvals";

/// Days the details of a request are kept after it expired.
pub(crate) const DETAILS_RETENTION_DAYS: u32 = 30;

/// The cleanup clears the old details of every tenant of a database at once.
pub(crate) const CLEAN_APPROVALS_REASON: CrossTenant = CrossTenant::new(
    "kernel.clean_approvals",
    "Clear the details of approval requests 30 days after they expired, for every tenant of a database.",
);

/// Rows cleared per pass, and passes per run (what is left waits for the next day).
const BATCH: u64 = 500;
const PASSES: usize = 20;

/// The daily schedule of the cleanup, one job per database.
pub(crate) fn schedule() -> Schedule {
    Schedule::new(CLEAN_APPROVALS, CLEAN_APPROVALS, std::time::Duration::from_secs(86_400))
}

/// The retention entry of the details.
pub(crate) fn retention_policy() -> RetentionPolicy {
    RetentionPolicy::new(
        "kernel.approval_details",
        "What a command an AI agent asked to run contains (its body fields and query, secrets masked: recipients, \
         copies, ids…), shown to the people who decide. Cleared 30 days after the request expired, and at once when \
         the account of the person who asked is deleted.",
        DataCategory::Basic,
        Keep::Days(DETAILS_RETENTION_DAYS),
    )
}

/// The cleanup job: clears the details of requests that expired more than [`DETAILS_RETENTION_DAYS`] days ago.
pub(crate) struct CleanApprovals;

#[async_trait::async_trait]
impl JobHandler for CleanApprovals {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let sweep = job.sweep_all_tenants(&CLEAN_APPROVALS_REASON)?;
        let before = now() - SignedDuration::from_hours(24 * i64::from(DETAILS_RETENTION_DAYS));
        let mut cleared = 0;
        for _ in 0..PASSES {
            // tenant-scope: job dọn của cả database (một job mỗi database), chỉ xoá `details` đã quá hạn lưu.
            let old = SqlQuery::select()
                .column(Alias::new("id"))
                .from(Alias::new(TABLE))
                .and_where(Expr::col(Alias::new("details")).is_not_null())
                .and_where(Expr::col(Alias::new("expires_at")).lt(before))
                .limit(BATCH)
                .to_owned();
            let update = SqlQuery::update()
                .table(Alias::new(TABLE))
                .value(Alias::new("details"), Option::<String>::None)
                .and_where(Expr::col(Alias::new("id")).in_subquery(old))
                .to_owned();
            let transaction = sweep.begin_write().await?;
            let done = crate::db::Via::of(&transaction).execute(&update).await?.rows_affected();
            transaction.commit().await?;
            cleared += done;
            if done < BATCH {
                break;
            }
        }
        if cleared > 0 {
            tracing::info!(cleared, "details of old approval requests cleared");
        }
        Ok(())
    }
}

/// The kernel's part for one user, `inner` (the interface flags) with the approval requests that person's agents
/// raised: exported under `approval_requests`; on account deletion their details are cleared (on redelivery there is
/// nothing left to clear).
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
        tracing::info!(user_id = %user_id, cleared, "approval details of a deleted user cleared");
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
        Ok(part)
    }
}
