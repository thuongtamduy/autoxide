//! Quản lý trả lời tự động: duyệt câu trả lời mẫu, xem thử, nhật ký, phản hồi "hữu ích /
//! không đúng" của người mua, nút "gặp nhân viên".

use autoxide_kernel::time::{Date, Duration, Timestamp};
use std::collections::BTreeMap;

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{Col, Cond, Queries as _};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use uuid::Uuid;

use crate::api::{InboundQuestion, ReplyDecision, Requester};
use crate::entity::auto_reply;
use crate::events;
use crate::extras::{SavedReply, saved_reply_not_found};
use crate::permissions::AUTO_REPLY_MANAGE;
use crate::service::{SupportService, Ticket, Viewer, finish, now};
use crate::status::Status;
use autoxide_kernel::event::Change;

pub(crate) type AutoReply = auto_reply::Model;

impl SupportService {
    /// Bật / tắt trả lời tự động cho câu trả lời mẫu `id` (`support.auto_reply.manage` ở nút của
    /// nó). Bật = người gọi duyệt nguyên văn câu trả lời, kèm cách hỏi mẫu và ngày phải rà lại.
    pub(crate) async fn approve_reply(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        enabled: bool,
        questions: BTreeMap<String, Vec<String>>,
        review_due_on: Option<Date>,
    ) -> Result<SavedReply, Error> {
        let today = Timestamp::now().date_utc();
        if enabled {
            let mut problems = Vec::new();
            let count: usize = questions.values().map(Vec::len).sum();
            if count == 0
                || count > 50
                || questions
                    .values()
                    .flatten()
                    .any(|q| q.trim().is_empty() || q.chars().count() > 300)
            {
                problems.push(FieldError::new(
                    "questions",
                    "invalid",
                    "give 1 to 50 example questions per language, each 1 to 300 characters",
                ));
            }
            finish(problems)?;
            if review_due_on.is_none_or(|day| {
                day < today || today.checked_add_days(366).is_some_and(|limit| day > limit)
            }) {
                return Err(Error::new(
                    ErrorKind::Validation,
                    "support.macro_not_approved",
                    "Give `review_due_on`: a day from today to one year ahead when someone checks this answer again.",
                )
                .with_field(FieldError::new("review_due_on", "required", "a day from today to one year ahead")));
            }
        }
        let transaction = tenant.db().begin_write().await?;
        let current = transaction
            .find::<SavedReply>()
            .filter(SavedReply::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| saved_reply_not_found(id))?;
        let target = OrgTarget::owned(OrgId::from_uuid(current.org_id), current.created_by);
        principal.require_write_at(&transaction, &AUTO_REPLY_MANAGE, target).await?;
        let mut update = transaction
            .update::<SavedReply>()
            .set(SavedReply::AUTO_REPLY, enabled)
            .set(SavedReply::UPDATED_AT, now())
            .filter(SavedReply::ID.eq(id));
        if enabled {
            update = update
                .set(
                    SavedReply::QUESTIONS,
                    serde_json::to_string(&questions).map_err(Error::internal)?,
                )
                .set(SavedReply::APPROVED_BY, Some(principal.user_id()))
                .set(SavedReply::APPROVED_AT, Some(now()))
                .set(SavedReply::REVIEW_DUE_ON, review_due_on.map(|day| day.to_string()));
        }
        let after = update.returning().await?.pop().ok_or_else(|| saved_reply_not_found(id))?;
        self.settings_event(
            &transaction,
            tenant,
            principal,
            after.org_id,
            events::SettingsDetails {
                saved_reply: Some(id),
                auto_reply: Some(enabled),
                ..Default::default()
            },
        )
        .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Xem thử: quyết định trả lời tự động cho câu `text` ở nút `org` mà không gửi gì.
    pub(crate) async fn preview(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
        text: &str,
        locale: &str,
    ) -> Result<ReplyDecision, Error> {
        principal
            .require_at(
                &tenant.db().read(),
                &AUTO_REPLY_MANAGE,
                OrgTarget::unowned(OrgId::from_uuid(org)),
            )
            .await?;
        if self.parts.ai.is_none() {
            return Err(auto_reply_unavailable());
        }
        let question = InboundQuestion {
            org_id: org,
            thread: "support.preview".to_owned(),
            requester: Requester::User(principal.user_id()),
            text: text.to_owned(),
            locale: locale.to_owned(),
            auto_replies_in_row: 0,
        };
        self.decide(tenant, &question, None).await
    }

    /// Nhật ký trả lời tự động của nút `org`, mới trước.
    pub(crate) async fn auto_replies(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<AutoReply>, Error> {
        let scope =
            principal.scope(&AUTO_REPLY_MANAGE, AutoReply::ORG_ID, None::<Col<AutoReply, Uuid>>)?;
        tenant.db().read().find::<AutoReply>().filter(scope).page(AutoReply::ID, page).await
    }

    /// Người mua báo câu trả lời tự động `reply_id` (id nhật ký hay id tin đã gửi) của phiếu là hữu ích hay không đúng. Câu trả lời
    /// mẫu bị báo "không đúng" từ `AUTOXIDE_SUPPORT_AUTO_REPLY_FLAG_LIMIT` lần trong 7 ngày thì thôi dùng.
    pub(crate) async fn feedback(
        &self,
        tenant: &TenantContext,
        viewer: Viewer<'_>,
        ticket_id: Uuid,
        reply_id: Uuid,
        helpful: bool,
    ) -> Result<AutoReply, Error> {
        self.get(tenant, viewer, ticket_id).await?;
        let transaction = tenant.db().begin_write().await?;
        // Người mua chỉ thấy tin nhắn (cờ `auto_reply`), không thấy nhật ký: nhận cả id nhật ký lẫn id
        // của tin đã gửi.
        let current = transaction
            .find::<AutoReply>()
            .filter(
                Cond::any()
                    .with(AutoReply::ID.eq(reply_id))
                    .with(AutoReply::REPLY_MESSAGE_ID.eq(Some(reply_id))),
            )
            .filter(AutoReply::THREAD.eq(format!("support.ticket:{ticket_id}")))
            .one()
            .await?
            .ok_or_else(|| reply_not_found(reply_id))?;
        let feedback = Some(if helpful { "helpful" } else { "wrong" }.to_owned());
        transaction
            .update::<AutoReply>()
            .set(AutoReply::FEEDBACK, feedback.clone())
            .filter(AutoReply::ID.eq(current.id))
            .exec()
            .await?;
        let after = AutoReply { feedback, ..current.clone() };
        if !helpful && let Some(macro_id) = current.macro_id {
            let since = Timestamp::now() - Duration::from_hours(24 * 7);
            let wrong = transaction
                .find::<AutoReply>()
                .filter(AutoReply::MACRO_ID.eq(Some(macro_id)))
                .filter(AutoReply::FEEDBACK.eq(Some("wrong".to_owned())))
                .filter(AutoReply::CREATED_AT.gte(since))
                .count()
                .await?;
            if wrong >= i64::from(self.config.auto_reply_flag_limit) {
                let disabled = transaction
                    .update::<SavedReply>()
                    .set(SavedReply::AUTO_REPLY, false)
                    .filter(SavedReply::ID.eq(macro_id))
                    .filter(SavedReply::AUTO_REPLY.eq(true))
                    .returning()
                    .await?
                    .pop();
                if let Some(disabled) = disabled {
                    let event = events::AutoReplyDisabled(Change::created(
                        events::AutoReplyDisabledSnapshot {
                            macro_id,
                            org_id: disabled.org_id,
                            reason: "reported_wrong".to_owned(),
                        },
                    ));
                    self.parts
                        .outbox
                        .record(&transaction, tenant, Actor::system(), None, &event)
                        .await?;
                }
            }
        }
        transaction.commit().await?;
        Ok(after)
    }

    /// Người mua bấm "gặp nhân viên": thôi trả lời tự động trong phiếu, phiếu chờ nhân viên.
    pub(crate) async fn handoff(
        &self,
        tenant: &TenantContext,
        viewer: Viewer<'_>,
        ticket_id: Uuid,
    ) -> Result<Ticket, Error> {
        self.get(tenant, viewer, ticket_id).await?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá phiếu: ghi lại cả dòng ở dưới, không đè thay đổi người khác vừa ghi.
        let before = crate::service::lock_ticket(&transaction, ticket_id).await?;
        if before.status == Status::Closed.as_str() {
            return Err(crate::status::ticket_closed());
        }
        let mut row = before.clone();
        row.auto_reply_paused = true;
        if before.status != Status::Open.as_str() {
            let policy = self.policy(tenant, before.org_id).await?.policy;
            crate::sla::transition(&mut row, &before, Status::PendingAgent, None, &policy, now());
        }
        row.updated_at = now();
        let after = crate::service::save_ticket(&transaction, row).await?;
        self.system_line(&transaction, tenant, ticket_id, "handoff", now()).await?;
        self.record_changes(&transaction, tenant, Actor::public(), &before, &after, false).await?;
        transaction.commit().await?;
        Ok(after)
    }
}

pub(crate) fn auto_reply_unavailable() -> Error {
    Error::unavailable(
        "support.auto_reply_unavailable",
        "Automatic answers are not available: module `ai` is not installed or not set up.",
    )
}

fn reply_not_found(id: Uuid) -> Error {
    Error::not_found("support.auto_reply_not_found", "This ticket has no automatic answer `{id}`.")
        .with_param("id", id)
}
