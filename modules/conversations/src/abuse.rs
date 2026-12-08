//! Chống lạm dụng: nhân viên chặn người mua viết tới nút của cuộc trò chuyện (gỡ chặn được), người
//! mua hay nhân viên báo vi phạm một cuộc / một tin, người có `conversations.manage` xem và xử lý báo
//! cáo. Không đọc tin để làm việc gì khác.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Cond, Queries as _, TenantKey};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use uuid::Uuid;

use crate::entity::{block, message, report};
use crate::events::{self, Changed};
use crate::permissions::MANAGE;
use crate::service::{ConversationsService, Viewer, finish, now, target};
use crate::threads::actor_of;

/// Độ dài tối đa của lý do.
const REASON_MAX: usize = 1000;
const BLOCK_REASON_MAX: usize = 500;

pub(crate) type Report = report::Model;

impl ConversationsService {
    /// Chặn (`blocked = true`) hay gỡ chặn người mua của cuộc `id` viết tới nút của cuộc đó
    /// (`conversations.manage`). Gọi lại không đổi gì.
    pub(crate) async fn set_block(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        blocked: bool,
        reason: &str,
    ) -> Result<bool, Error> {
        // Bản vừa commit: quyền ghi xét theo người được giao, bản sao trễ có thể còn người cũ.
        let thread = self.get_latest(tenant, Viewer::Staff(principal), id).await?;
        principal.require_write_at_unlocked(&tenant.db().read(), &MANAGE, target(&thread)).await?;
        let reason = reason.trim();
        if reason.chars().count() > BLOCK_REASON_MAX {
            return Err(Error::validation(vec![
                FieldError::new("reason", "length", "must be at most {max} characters")
                    .with_param("max", BLOCK_REASON_MAX),
            ]));
        }
        let Some(customer) = thread.customer_user_id else {
            return Ok(false);
        };
        let transaction = tenant.db().begin_write().await?;
        let changed = if blocked {
            transaction
                .insert(block::Model {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    org_id: thread.org_id,
                    user_id: customer,
                    reason: reason.to_owned(),
                    blocked_by: Some(principal.user_id()),
                    created_at: now(),
                })
                .on_conflict_do_nothing([
                    block::Model::TENANT_ID.key(),
                    block::Model::ORG_ID.key(),
                    block::Model::USER_ID.key(),
                ])
                .exec()
                .await?
        } else {
            transaction
                .delete::<block::Model>()
                .filter(block::Model::ORG_ID.eq(thread.org_id))
                .filter(block::Model::USER_ID.eq(customer))
                .exec()
                .await?
        };
        if changed > 0 {
            let event = events::CustomerBlocked(Changed::created(
                events::BlockSnapshot { org_id: thread.org_id, user_id: customer, blocked },
                Vec::new(),
            ));
            let subject = events::thread_subject(id);
            self.parts
                .outbox
                .record(&transaction, tenant, Actor::from(principal), subject, &event)
                .await?;
        }
        transaction.commit().await?;
        Ok(blocked)
    }

    /// Báo vi phạm cuộc `id` (và tin `message_id` nếu có) — người mua của cuộc hay nhân viên đọc được
    /// nó.
    pub(crate) async fn report(
        &self,
        tenant: &TenantContext,
        viewer: Viewer<'_>,
        id: Uuid,
        message_id: Option<Uuid>,
        reason: &str,
    ) -> Result<Report, Error> {
        let thread = self.get_latest(tenant, viewer, id).await?;
        let mut problems = Vec::new();
        let reason = reason.trim();
        if !(1..=REASON_MAX).contains(&reason.chars().count()) {
            problems.push(
                FieldError::new("reason", "length", "must be 1 to {max} characters")
                    .with_param("max", REASON_MAX),
            );
        }
        if let Some(message_id) = message_id {
            // Bản vừa commit: tin vừa gửi (bản sao trễ chưa có) báo được ngay.
            let known = tenant
                .db()
                .read_latest()
                .find::<message::Model>()
                .filter(message::Model::ID.eq(message_id))
                .filter(message::Model::THREAD_ID.eq(id))
                .exists()
                .await?;
            if !known {
                problems.push(FieldError::new(
                    "message_id",
                    "unknown",
                    "is not a message of this conversation",
                ));
            }
        }
        finish(problems)?;
        let row = report::Model {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: thread.org_id,
            thread_id: id,
            message_id,
            reporter_kind: if viewer.is_staff() { "agent" } else { "customer" }.to_owned(),
            reporter_user_id: Some(viewer.user_id()),
            reason: reason.to_owned(),
            status: "open".to_owned(),
            resolved_by: None,
            resolved_at: None,
            created_at: now(),
        };
        let transaction = tenant.db().begin_write().await?;
        transaction.insert(row.clone()).exec().await?;
        let event = events::ReportCreated(Changed::created(report_snapshot(&row), Vec::new()));
        let subject = events::thread_subject(id);
        self.parts.outbox.record(&transaction, tenant, actor_of(viewer), subject, &event).await?;
        transaction.commit().await?;
        Ok(row)
    }

    /// Một trang báo vi phạm trong phạm vi `conversations.manage`, mới trước (mặc định).
    pub(crate) async fn reports(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        status: Option<&str>,
        page: &PageRequest,
    ) -> Result<Page<Report>, Error> {
        let scope = principal.scope(&MANAGE, report::Model::ORG_ID, None::<Col<Report, Uuid>>)?;
        let mut condition = Cond::all().with(scope);
        if let Some(status) = status {
            condition = condition.with(report::Model::STATUS.eq(status.to_owned()));
        }
        tenant.db().read().find::<Report>().filter(condition).page(report::Model::ID, page).await
    }

    /// Đánh dấu báo cáo `id` đã xử lý (`conversations.manage` ở nút của nó).
    pub(crate) async fn resolve_report(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Report, Error> {
        let missing = || {
            Error::not_found(
                "conversations.report_not_found",
                "There is no report `{id}` you can see.",
            )
            .with_param("id", id)
        };
        // Bản vừa commit: báo cáo vừa được người khác xử lý thì không ghi đè người xử lý, không ghi event lần hai.
        let before = tenant
            .db()
            .read_latest()
            .find::<Report>()
            .filter(report::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(missing)?;
        let read = tenant.db().read();
        let at = autoxide_kernel::access::OrgTarget::unowned(OrgId::from_uuid(before.org_id));
        principal
            .require_at(&read, &MANAGE, at)
            .await
            .map_err(|error| if error.code() == "org_out_of_scope" { missing() } else { error })?;
        if before.status == "resolved" {
            return Ok(before);
        }
        self.mark_resolved(tenant, principal, &before).await
    }

    /// Phần ghi của [`resolve_report`](Self::resolve_report) trên `before` đã đọc (chưa xử lý, quyền đã kiểm).
    pub(crate) async fn mark_resolved(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        before: &Report,
    ) -> Result<Report, Error> {
        let id = before.id;
        let missing = || {
            Error::not_found(
                "conversations.report_not_found",
                "There is no report `{id}` you can see.",
            )
            .with_param("id", id)
        };
        let transaction = tenant.db().begin_write().await?;
        let moment = now();
        let changed = transaction
            .update::<Report>()
            .set(report::Model::STATUS, "resolved".to_owned())
            .set(report::Model::RESOLVED_BY, Some(principal.user_id()))
            .set(report::Model::RESOLVED_AT, Some(moment))
            .filter(report::Model::ID.eq(id))
            .filter(report::Model::STATUS.ne("resolved".to_owned()))
            .exec()
            .await?;
        if changed == 0 {
            // Người khác vừa xử lý giữa lúc đọc và lúc ghi: trả bản của họ.
            transaction.rollback().await?;
            return tenant
                .db()
                .read_latest()
                .find::<Report>()
                .filter(report::Model::ID.eq(id))
                .one()
                .await?
                .ok_or_else(missing);
        }
        let mut after = before.clone();
        after.status = "resolved".to_owned();
        after.resolved_by = Some(principal.user_id());
        after.resolved_at = Some(moment);
        let event = events::ReportResolved(Changed::updated(
            report_snapshot(before),
            report_snapshot(&after),
            Vec::new(),
        ));
        let subject = events::thread_subject(before.thread_id);
        self.parts
            .outbox
            .record(&transaction, tenant, Actor::from(principal), subject, &event)
            .await?;
        transaction.commit().await?;
        Ok(after)
    }
}

fn report_snapshot(row: &Report) -> events::ReportSnapshot {
    events::ReportSnapshot {
        id: row.id,
        org_id: row.org_id,
        thread_id: row.thread_id,
        message_id: row.message_id,
        reporter_kind: row.reporter_kind.clone(),
        status: row.status.clone(),
    }
}
