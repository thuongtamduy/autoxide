//! Danh sách chặn và bounce.
//!
//! - Địa chỉ trong danh sách chặn không bao giờ nhận mail chiến dịch (kiểm ngay trước khi gửi).
//! - Hard bounce hay khiếu nại một lần là chặn; soft bounce chặn khi tới
//!   `AUTOXIDE_NEWSLETTER_SOFT_BOUNCE_LIMIT` lần.
//! - Nguồn: event `mail.delivery_failed` của module `mail` (máy chủ nhận từ chối hẳn — coi là
//!   hard bounce), nghe **bằng tên** (`autoxide_kernel::unstable::mail::DELIVERY_FAILED`), và endpoint chung
//!   `POST /api/v1/newsletter/bounces` cho dịch vụ gửi mail bên ngoài gọi.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Expr, Queries, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Delivered, EventHandler};
use autoxide_kernel::http::Schema;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::campaigns::sending::DeliveryStatus;
use crate::entity::{DeliveryRow, SubscriberRow, SuppressionRow};
use crate::events;
use crate::permissions::{NEWSLETTER_MANAGE, NEWSLETTER_READ, NEWSLETTER_READ_PERSONAL};
use crate::service::{NewsletterService, now, suppression_not_found};
use crate::text;
use autoxide_kernel::event::Change;

/// Why an address is suppressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SuppressionReason {
    /// The receiving server refused the address for good.
    HardBounce,
    /// Temporary failures reached `AUTOXIDE_NEWSLETTER_SOFT_BOUNCE_LIMIT`.
    SoftBounce,
    /// The person marked a mail as spam.
    Complaint,
    /// Added by an admin.
    Manual,
}

impl SuppressionReason {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            SuppressionReason::HardBounce => "hard_bounce",
            SuppressionReason::SoftBounce => "soft_bounce",
            SuppressionReason::Complaint => "complaint",
            SuppressionReason::Manual => "manual",
        }
    }
}

/// Kind of a bounce report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum BounceKind {
    /// Refused for good (unknown mailbox…): suppressed at once.
    Hard,
    /// Refused for now (mailbox full…): suppressed after a number of them.
    Soft,
    /// Marked as spam by the person: suppressed at once.
    Complaint,
}

/// Bộ lọc danh sách chặn.
#[derive(Debug, Clone, Default)]
pub(crate) struct SuppressionFilter {
    /// Một phần địa chỉ email.
    pub email: Option<String>,
}

/// What a bounce report did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
pub(crate) struct BounceOutcome {
    /// The address is (now or already) suppressed.
    pub suppressed: bool,
}

impl NewsletterService {
    /// Một trang danh sách chặn, mới trước (mặc định). Cần `newsletter.read`.
    pub(crate) async fn list_suppressions(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &SuppressionFilter,
        page: &PageRequest,
    ) -> Result<Page<SuppressionRow>, Error> {
        principal.require(&NEWSLETTER_READ)?;
        let personal = principal.sees_personal(&NEWSLETTER_READ_PERSONAL)?;
        let read = tenant.db().read();
        let mut select = read.find::<SuppressionRow>();
        if let Some(email) =
            filter.email.as_deref().map(str::trim).filter(|email| !email.is_empty())
        {
            // Lọc theo email làm lộ email (bước 54 P8).
            principal.require(&NEWSLETTER_READ_PERSONAL)?;
            select = select.filter(
                SuppressionRow::EMAIL.contains(&autoxide_kernel::unstable::search::fold(email)),
            );
        }
        let Page { data, pagination } = select.page(SuppressionRow::ID, page).await?;
        let data = data
            .into_iter()
            .map(|mut row| {
                if !personal {
                    row.email = autoxide_kernel::privacy::mask_email(&row.email);
                }
                row
            })
            .collect();
        Ok(Page { data, pagination })
    }

    /// Chặn `email` bằng tay. Đã có thì trả dòng cũ. Cần `newsletter.manage`.
    pub(crate) async fn add_suppression(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        email: &str,
        note: Option<&str>,
    ) -> Result<SuppressionRow, Error> {
        principal.require(&NEWSLETTER_MANAGE)?;
        let mut problems = Vec::new();
        let email = autoxide_kernel::unstable::email::checked(email, "email", &mut problems);
        let note = text::line(note, "note", 255, &mut problems);
        let Some(email) = email.filter(|_| problems.is_empty()) else {
            return Err(Error::validation(problems));
        };
        let transaction = tenant.db().begin_write().await?;
        let row = self
            .suppress(
                &transaction,
                tenant,
                Actor::from(principal),
                &email,
                SuppressionReason::Manual,
                note,
            )
            .await?;
        transaction.commit().await?;
        Ok(row)
    }

    /// Bỏ chặn dòng `id`; đếm soft bounce của địa chỉ về 0. Cần `newsletter.manage`.
    pub(crate) async fn remove_suppression(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        principal.require(&NEWSLETTER_MANAGE)?;
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<SuppressionRow>()
            .filter(SuppressionRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| suppression_not_found(id))?;
        transaction.delete::<SuppressionRow>().filter(SuppressionRow::ID.eq(id)).exec().await?;
        transaction
            .update::<SubscriberRow>()
            .set(SubscriberRow::SOFT_BOUNCES, 0)
            .filter(SubscriberRow::EMAIL.eq(row.email.clone()))
            .exec()
            .await?;
        let event = events::SuppressionRemoved(Change::new(
            Some(events::SuppressionSnapshot { id: row.id, reason: row.reason.clone() }),
            None,
        ));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::suppression_subject(id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Báo một bounce hay khiếu nại cho `email` (dịch vụ gửi mail ngoài gọi). Cần
    /// `newsletter.manage`.
    pub(crate) async fn report_bounce(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        email: &str,
        kind: BounceKind,
        note: Option<&str>,
    ) -> Result<BounceOutcome, Error> {
        principal.require(&NEWSLETTER_MANAGE)?;
        let mut problems = Vec::new();
        let email = autoxide_kernel::unstable::email::checked(email, "email", &mut problems);
        let note = text::line(note, "reason", 255, &mut problems);
        let Some(email) = email.filter(|_| problems.is_empty()) else {
            return Err(Error::validation(problems));
        };
        self.bounce(tenant, Actor::from(principal), &email, kind, note).await
    }

    /// Ghi một bounce: hard / khiếu nại thì chặn; soft thì đếm, tới ngưỡng thì chặn.
    pub(crate) async fn bounce(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        email: &str,
        kind: BounceKind,
        note: Option<String>,
    ) -> Result<BounceOutcome, Error> {
        let transaction = tenant.db().begin_write().await?;
        let reason = match kind {
            BounceKind::Hard => Some(SuppressionReason::HardBounce),
            BounceKind::Complaint => Some(SuppressionReason::Complaint),
            BounceKind::Soft => {
                transaction
                    .update::<SubscriberRow>()
                    .set_expr(
                        SubscriberRow::SOFT_BOUNCES,
                        SubscriberRow::SOFT_BOUNCES.expr() + Expr::value(1),
                    )
                    .filter(SubscriberRow::EMAIL.eq(email.to_owned()))
                    .exec()
                    .await?;
                let count = transaction
                    .find::<SubscriberRow>()
                    .filter(SubscriberRow::EMAIL.eq(email.to_owned()))
                    .one()
                    .await?
                    .map_or(0, |row| row.soft_bounces);
                let limit = i32::try_from(self.config.soft_bounce_limit).unwrap_or(i32::MAX);
                (count >= limit).then_some(SuppressionReason::SoftBounce)
            }
        };
        if let Some(reason) = reason {
            self.suppress(&transaction, tenant, actor, email, reason, note).await?;
        }
        let suppressed = transaction
            .find::<SuppressionRow>()
            .filter(SuppressionRow::EMAIL.eq(email.to_owned()))
            .exists()
            .await?;
        transaction.commit().await?;
        Ok(BounceOutcome { suppressed })
    }

    /// Thêm `email` vào danh sách chặn (đã có thì giữ dòng cũ), kèm event khi thêm mới.
    async fn suppress(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        email: &str,
        reason: SuppressionReason,
        note: Option<String>,
    ) -> Result<SuppressionRow, Error> {
        let fresh = SuppressionRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            email: email.to_owned(),
            reason: reason.as_str().to_owned(),
            note,
            created_at: now(),
        };
        let inserted = transaction
            .insert(fresh)
            .on_conflict_do_nothing([SuppressionRow::TENANT_ID.key(), SuppressionRow::EMAIL.key()])
            .exec()
            .await?;
        let row = transaction
            .find::<SuppressionRow>()
            .filter(SuppressionRow::EMAIL.eq(email.to_owned()))
            .one()
            .await?
            .ok_or_else(|| Error::internal("suppression row vanished"))?;
        if inserted > 0 {
            let event = events::SuppressionAdded(Change::new(
                None,
                Some(events::SuppressionSnapshot { id: row.id, reason: row.reason.clone() }),
            ));
            self.outbox
                .record(transaction, tenant, actor, events::suppression_subject(row.id), &event)
                .await?;
            tracing::info!(suppression_id = %row.id, reason = reason.as_str(), "address suppressed");
        }
        Ok(row)
    }
}

/// Bên nhận event `mail.delivery_failed`: mail của bản tin (hay gửi tới một người đăng ký) bị
/// từ chối hẳn → lượt gửi thành `failed`, địa chỉ bị chặn (hard bounce). Nhận lại cùng event
/// không đổi gì thêm.
pub(crate) struct DeliveryFailures(pub Arc<NewsletterService>);

#[autoxide_kernel::async_trait]
impl EventHandler for DeliveryFailures {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        if event.name != autoxide_kernel::unstable::mail::DELIVERY_FAILED {
            return Ok(());
        }
        let service = &self.0;
        // Mail bị từ chối thuộc khách của event (module `mail` ghi event theo khách gửi mail).
        let tenant = &event.tenant;
        let to = event.payload.get("to").and_then(|to| to.as_str()).unwrap_or_default();
        // `Ada <ada@example.com>` → `ada@example.com`.
        let address = match (to.rfind('<'), to.rfind('>')) {
            (Some(start), Some(end)) if start < end => &to[start + 1..end],
            _ => to,
        };
        let email = autoxide_kernel::unstable::email::normalize(address);
        let code = event.payload.get("code").and_then(|code| code.as_str()).map(str::to_owned);
        // Chỉ lỗi chắc chắn của địa chỉ người nhận mới chặn; lỗi của bên gửi (5.1.7,
        // 5.1.8…), hộp thư đầy, thư quá cỡ thì chỉ ghi thư đó hỏng. Event thiếu `hard` (ghi trước khi nâng cấp, hay
        // module ngoài theo hợp đồng cũ): không chắc lỗi thuộc địa chỉ nên không chặn, chỉ ghi thư hỏng.
        let hard = event.payload.get("hard").and_then(serde_json::Value::as_bool).unwrap_or(false);
        let delivery_id = event
            .payload
            .get("dedupe_key")
            .and_then(|key| key.as_str())
            .and_then(|key| key.strip_prefix("newsletter.delivery:"))
            .and_then(|id| id.parse::<Uuid>().ok());
        if let Some(id) = delivery_id {
            let transaction = tenant.db().begin_write().await?;
            transaction
                .update::<DeliveryRow>()
                .set(DeliveryRow::STATUS, DeliveryStatus::Failed.as_str().to_owned())
                .set(
                    DeliveryRow::ERROR,
                    Some(if hard { "hard_bounce" } else { "rejected" }.to_owned()),
                )
                .filter(DeliveryRow::ID.eq(id))
                .exec()
                .await?;
            transaction.commit().await?;
        }
        let known = tenant
            .db()
            .read()
            .find::<SubscriberRow>()
            .filter(SubscriberRow::EMAIL.eq(email.clone()))
            .exists()
            .await?;
        if hard
            && (delivery_id.is_some() || known)
            && autoxide_kernel::unstable::email::is_valid(&email)
        {
            let note = code.map(|code| format!("smtp {code}"));
            service.bounce(tenant, Actor::system(), &email, BounceKind::Hard, note).await?;
        }
        Ok(())
    }
}
