//! Nhắc khi flash sale bắt đầu. Người mua bấm "Nhắc tôi": một dòng
//! `promotions_reminders` kèm bằng chứng đồng ý riêng cho đúng lần nhắc đó trong sổ đồng ý của
//! `compliance` (bước 37) — không thành đồng ý nhận quảng cáo. Job `promotions.send_reminders`
//! gửi qua `notifications` trước giờ mở `REMINDER_LEAD_MINUTES` phút; mỗi lời nhắc gửi một lần.

use autoxide_compliance::api::{ConsentEvidence, ConsentKey, ConsentSubject};
use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::Schema;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::reference::Submitted;
use autoxide_notifications::api::{
    Category, Channel, Notification, NotificationKind, NotificationTemplate, Recipient,
};
use serde::Serialize;
use serde_json::json;
use uuid::Uuid;

use crate::entity::{promotion, reminder, translation};
use crate::model::Kind;
use crate::service::{PromotionsService, now, read_fresh};

/// Gửi trước giờ mở bấy nhiêu phút.
pub(crate) const REMINDER_LEAD_MINUTES: i64 = 10;
/// Số lời nhắc chưa gửi tối đa của một người.
pub(crate) const MAX_REMINDERS_PER_USER: i64 = 50;
/// Mục đích trong sổ đồng ý: chỉ cho lời nhắc này, không phải quảng cáo.
const CONSENT_PURPOSE: &str = "promotions.flash_sale_reminder";

/// Loại thông báo: người mua tự bấm "Nhắc tôi" nên là thông báo theo yêu cầu, không phải quảng cáo.
pub(crate) const FLASH_SALE_STARTING: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp, Channel::WebPush, Channel::MobilePush, Channel::Email],
    NotificationTemplate::new(
        "promotions.flash_sale_starting",
        "{title} starts soon",
        "The flash sale {title} you asked to be reminded of starts in a few minutes.",
        "{title} starts soon",
    ),
);

/// A reminder of a flash sale.
#[derive(Debug, Serialize, Schema)]
#[schema(as = PromotionsReminder)]
pub(crate) struct ReminderView {
    pub promotion_id: Uuid,
    /// When the reminder is sent.
    pub remind_at: Timestamp,
    /// When it was sent; `null` until then.
    pub sent_at: Option<Timestamp>,
}

fn present(row: &reminder::Model) -> ReminderView {
    ReminderView { promotion_id: row.promotion_id, remind_at: row.remind_at, sent_at: row.sent_at }
}

fn source_ref(promotion: Uuid, user: Uuid) -> String {
    format!("promotions.reminder:{promotion}:{user}")
}

impl PromotionsService {
    /// "Nhắc tôi" cho flash sale `id` (công khai, chưa bắt đầu). Bấm lại: trả lời nhắc đã có.
    pub(crate) async fn remind_me(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Submitted<ReminderView>, Error> {
        let program = tenant
            .db()
            .read()
            .find::<promotion::Model>()
            .filter(promotion::Model::ID.eq(id))
            .one()
            .await?
            .filter(|row| {
                row.public
                    && row.kind == Kind::FlashSale.as_str()
                    && matches!(row.status.as_str(), "scheduled" | "active")
            })
            .ok_or_else(|| crate::programs::not_found(id))?;
        let at = now();
        if program.starts_at <= at {
            return Err(Error::conflict(
                "promotions.flash_sale_started",
                "The flash sale has already started; there is nothing to remind you of.",
            ));
        }
        let user = principal.user_id();
        let existing = read_fresh(
            tenant,
            Cond::all()
                .with(reminder::Model::PROMOTION_ID.eq(id))
                .with(reminder::Model::USER_ID.eq(user)),
        )
        .await?;
        if let Some(found) = existing.first() {
            return Ok(Submitted::Replayed(present(found)));
        }
        // Đếm qua transaction ghi ngắn (như `read_fresh`): thấy lời nhắc request khác vừa ghi.
        let check = tenant.db().begin_write().await?;
        let pending = check
            .find::<reminder::Model>()
            .filter(reminder::Model::USER_ID.eq(user))
            .filter(reminder::Model::SENT_AT.is_null())
            .count()
            .await?;
        check.rollback().await?;
        if pending >= MAX_REMINDERS_PER_USER {
            return Err(Error::conflict(
                "promotions.too_many_reminders",
                "You have {max} reminders waiting; remove one before adding another.",
            )
            .with_param("max", MAX_REMINDERS_PER_USER));
        }
        // Đồng ý ghi ở `compliance` (ngoài transaction của module này); gọi lại cùng `source_ref`
        // không ghi thêm.
        let consent_id = match &self.consents {
            Some(ledger) => Some(
                ledger
                    .grant(
                        tenant.id(),
                        ConsentSubject::User(user),
                        ConsentKey::new(CONSENT_PURPOSE, format!("promotions.promotion:{id}"), ""),
                        ConsentEvidence::new(
                            "Remind me once when this flash sale starts.",
                            "1",
                            "flash_sale_reminder",
                        ),
                        &source_ref(id, user),
                    )
                    .await?
                    .id,
            ),
            None => None,
        };
        let remind_at = (program.starts_at - Duration::from_mins(REMINDER_LEAD_MINUTES)).max(at);
        // Hai lần bấm cùng lúc: khoá duy nhất (khách, chương trình, người) giữ một dòng.
        let transaction = tenant.db().begin_write().await?;
        transaction
            .insert(reminder::Model {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                promotion_id: id,
                user_id: user,
                channel: "any".to_owned(),
                consent_id,
                remind_at,
                sent_at: None,
                created_at: at,
            })
            .on_conflict_do_nothing([
                reminder::Model::TENANT_ID.key(),
                reminder::Model::PROMOTION_ID.key(),
                reminder::Model::USER_ID.key(),
            ])
            .exec()
            .await?;
        let row = find(&transaction, id, user)
            .await?
            .ok_or_else(|| Error::internal("the reminder just written cannot be read back"))?;
        transaction.commit().await?;
        Ok(Submitted::Created(present(&row)))
    }

    /// Bỏ lời nhắc (chưa gửi) và rút đồng ý của nó. Không có thì không làm gì.
    pub(crate) async fn forget_reminder(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        let user = principal.user_id();
        let transaction = tenant.db().begin_write().await?;
        let removed = transaction
            .delete::<reminder::Model>()
            .filter(reminder::Model::PROMOTION_ID.eq(id))
            .filter(reminder::Model::USER_ID.eq(user))
            .filter(reminder::Model::SENT_AT.is_null())
            .exec()
            .await?;
        transaction.commit().await?;
        if removed > 0
            && let Some(ledger) = &self.consents
        {
            ledger
                .withdraw(
                    tenant.id(),
                    ConsentSubject::User(user),
                    ConsentKey::new(CONSENT_PURPOSE, format!("promotions.promotion:{id}"), ""),
                    "flash_sale_reminder",
                    &source_ref(id, user),
                )
                .await?;
        }
        Ok(())
    }

    /// Job: gửi lời nhắc tới hạn của khách. Gửi trước (cùng `dedupe_key` thì `notifications` không
    /// tạo tin thứ hai), rồi đánh dấu `sent_at` có điều kiện: hai worker không gửi hai lần.
    pub(crate) async fn send_reminders(&self, tenant: &TenantContext) -> Result<u64, Error> {
        let Some(notifier) = &self.notifier else {
            return Ok(0);
        };
        let at = now();
        let read = tenant.db().read();
        let due = read
            .find::<reminder::Model>()
            .filter(reminder::Model::SENT_AT.is_null())
            .filter(reminder::Model::REMIND_AT.lte(at))
            .order_asc(reminder::Model::REMIND_AT)
            .limit(500)
            .all()
            .await?;
        let mut sent = 0;
        for row in due {
            let program = read
                .find::<promotion::Model>()
                .filter(promotion::Model::ID.eq(row.promotion_id))
                .one()
                .await?;
            // Chương trình đã huỷ, kết thúc hay tạm dừng: không nhắc, chỉ đánh dấu xong.
            let live = program.as_ref().is_some_and(|found| {
                matches!(found.status.as_str(), "scheduled" | "active") && found.ends_at > at
            });
            if live && let Some(program) = &program {
                let title = read
                    .find::<translation::Model>()
                    .filter(translation::Model::PROMOTION_ID.eq(program.id))
                    .order_asc(translation::Model::ID)
                    .one()
                    .await?
                    .map(|text| text.title)
                    .unwrap_or_default();
                let mut notification = Notification::new(
                    FLASH_SALE_STARTING.key(),
                    Recipient::User(row.user_id),
                    json!({"title": title}),
                    format!("promotions.reminder:{}", row.id),
                );
                notification.link = Some(format!("/promotions/{}", program.id));
                notifier.notify(tenant.id(), notification).await?;
            }
            let transaction = tenant.db().begin_write().await?;
            let marked = transaction
                .update::<reminder::Model>()
                .set(reminder::Model::SENT_AT, Some(at))
                .filter(reminder::Model::ID.eq(row.id))
                .filter(reminder::Model::SENT_AT.is_null())
                .exec()
                .await?;
            transaction.commit().await?;
            if live && marked > 0 {
                sent += 1;
            }
        }
        Ok(sent)
    }
}

/// Lời nhắc của người `user` cho chương trình `promotion` (đọc trong transaction ghi: vừa ghi xong).
async fn find(
    transaction: &TenantTx,
    promotion: Uuid,
    user: Uuid,
) -> Result<Option<reminder::Model>, Error> {
    transaction
        .find::<reminder::Model>()
        .filter(reminder::Model::PROMOTION_ID.eq(promotion))
        .filter(reminder::Model::USER_ID.eq(user))
        .one()
        .await
}
