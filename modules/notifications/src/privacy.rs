//! Dữ liệu cá nhân module giữ (Luật Bảo vệ dữ liệu cá nhân 91/2025/QH15 — cần đối chiếu): xuất cho
//! chủ tài khoản, xoá khi tài khoản bị xoá (event `auth.user_deleted`, nhận lại vô hại).

use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::privacy::{PeoplePage, PersonalData, deleted_user};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::{
    DeliverySetting, DeviceToken, Inbox, Message, OwnEvent, Preference, PushSubscription,
};
use crate::service::NotificationsService;

/// Số dòng đọc mỗi lô khi xuất hộp thư và nhật ký gửi. Bản xuất LUÔN đủ mọi dòng: chủ thể có quyền nhận toàn bộ dữ
/// liệu của mình (Luật 91/2025/QH15 Điều 4 khoản 1), cắt ở một trần là trả thiếu mà không ai biết. Hợp đồng
/// `PersonalData::export` của kernel trả một giá trị JSON (không có luồng), nên đọc theo lô keyset để mỗi câu truy vấn
/// nhỏ và đi theo index theo người dùng; tổng dữ liệu vẫn nằm trong bộ nhớ như phần của mọi module khác.
/// Test: lô nhỏ, để test đi qua nhiều lô.
const EXPORT_BATCH: u64 = if cfg!(test) { 3 } else { 1000 };

pub(crate) struct NotificationsPersonalData;

#[autoxide_kernel::async_trait]
impl PersonalData for NotificationsPersonalData {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let db = tenant.db();
        let read = db.read();
        // Mới nhất trước, theo lô: lô kế tiếp bắt đầu dưới id cuối của lô trước.
        let mut inbox = Vec::new();
        loop {
            let mut select = read.find::<Inbox>().filter(Inbox::USER_ID.eq(user_id));
            if let Some(last) = inbox.last().map(|row: &Inbox| row.id) {
                select = select.filter(Inbox::ID.lt(last));
            }
            let batch = select.order_desc(Inbox::ID).limit(EXPORT_BATCH).all().await?;
            let done = (batch.len() as u64) < EXPORT_BATCH;
            inbox.extend(batch);
            if done {
                break;
            }
        }
        let preferences =
            read.find::<Preference>().filter(Preference::USER_ID.eq(user_id)).all().await?;
        let browsers = read
            .find::<PushSubscription>()
            .filter(PushSubscription::USER_ID.eq(user_id))
            .all()
            .await?;
        let devices =
            read.find::<DeviceToken>().filter(DeviceToken::USER_ID.eq(user_id)).all().await?;
        let schedule = read
            .find::<DeliverySetting>()
            .filter(DeliverySetting::USER_ID.eq(user_id))
            .one()
            .await?;
        let mut messages = Vec::new();
        loop {
            let mut select = read.find::<Message>().filter(Message::USER_ID.eq(Some(user_id)));
            if let Some(last) = messages.last().map(|row: &Message| row.id) {
                select = select.filter(Message::ID.lt(last));
            }
            let batch = select.order_desc(Message::ID).limit(EXPORT_BATCH).all().await?;
            let done = (batch.len() as u64) < EXPORT_BATCH;
            messages.extend(batch);
            if done {
                break;
            }
        }
        // Không xuất secret: khoá `auth` của trình duyệt và token thiết bị.
        Ok(json!({
            "inbox": inbox.iter().map(|row| json!({
                "id": row.id, "kind": row.kind, "reason": row.reason, "title": row.title,
                "body": row.body, "link": row.link, "read_at": row.read_at, "done": row.done,
                "done_at": row.done_at, "saved": row.saved, "created_at": row.created_at,
            })).collect::<Vec<_>>(),
            "preferences": preferences.iter().map(|row| json!({
                "target": row.target, "channel": row.channel, "enabled": row.enabled,
            })).collect::<Vec<_>>(),
            "push_subscriptions": browsers.iter().map(|row| json!({
                "id": row.id, "endpoint": row.endpoint, "user_agent": row.user_agent, "created_at": row.created_at,
            })).collect::<Vec<_>>(),
            "devices": devices.iter().map(|row| json!({
                "id": row.id, "platform": row.platform, "app_id": row.app_id, "created_at": row.created_at,
            })).collect::<Vec<_>>(),
            "delivery_settings": schedule.map(|row| json!({
                "quiet_start": row.quiet_start, "quiet_end": row.quiet_end,
                "time_zone": row.time_zone, "digest": row.digest,
            })),
            "messages": messages.iter().map(|row| json!({
                "id": row.id, "kind": row.kind, "channel": row.channel, "status": row.status,
                "address": row.address, "created_at": row.created_at, "sent_at": row.sent_at,
            })).collect::<Vec<_>>(),
        }))
    }

    /// Người mà [`NotificationsService::erase_user`] còn thứ để xoá. Nhật ký gửi: chỉ dòng còn địa chỉ hay giá trị; dòng đã bỏ chúng ở lại cho
    /// thống kê. Event hộp thư (giữ vài ngày) không nêu riêng.
    async fn people(&self, tenant: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
        let db = tenant.db();
        let read = db.read_latest();
        let filled = Cond::any()
            .with(Message::ADDRESS.is_not_null())
            .with(Message::PARAMS.ne("{}".to_owned()))
            .with(Message::MAIL_EXTRAS.is_not_null());
        Ok(page.merge([
            page.read(read.find::<Inbox>(), Inbox::USER_ID).await?,
            page.read(read.find::<Preference>(), Preference::USER_ID).await?,
            page.read(read.find::<PushSubscription>(), PushSubscription::USER_ID).await?,
            page.read(read.find::<DeviceToken>(), DeviceToken::USER_ID).await?,
            page.read(read.find::<DeliverySetting>(), DeliverySetting::USER_ID).await?,
            page.read(read.find::<Message>().filter(filled), Message::USER_ID).await?,
        ]))
    }
}

impl NotificationsService {
    /// Xoá dữ liệu của người dùng `user` đã bị xoá: hộp thư, tuỳ chọn, đăng ký đẩy, event hộp thư thời gian thực gửi
    /// cho họ (giữ `recipient` và loại tin tới 7 ngày); nhật ký gửi giữ dòng (thống kê) nhưng bỏ địa chỉ và giá trị.
    /// Gọi lại vô hại.
    // Không dùng `self`: module đang tắt (chế độ "nghỉ") gọi được mà không có service.
    pub(crate) async fn erase_user(tenant: &TenantContext, user: Uuid) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        transaction.delete::<Inbox>().filter(Inbox::USER_ID.eq(user)).exec().await?;
        // Event chỉ dành cho người nhận (chỉ luồng thời gian thực đọc): outbox chép `recipient` của payload vào cột
        // `recipient_user_id` (có index cùng `tenant_id`).
        transaction
            .delete::<OwnEvent>()
            .filter(OwnEvent::NAME.is_in(crate::events::FOR_RECIPIENT.map(str::to_owned)))
            .filter(OwnEvent::RECIPIENT_USER_ID.eq(Some(user)))
            .exec()
            .await?;
        transaction.delete::<Preference>().filter(Preference::USER_ID.eq(user)).exec().await?;
        transaction
            .delete::<PushSubscription>()
            .filter(PushSubscription::USER_ID.eq(user))
            .exec()
            .await?;
        transaction.delete::<DeviceToken>().filter(DeviceToken::USER_ID.eq(user)).exec().await?;
        transaction
            .delete::<DeliverySetting>()
            .filter(DeliverySetting::USER_ID.eq(user))
            .exec()
            .await?;
        transaction
            .update::<Message>()
            .set(Message::ADDRESS, None)
            .set(Message::PARAMS, "{}".to_owned())
            .set(Message::MAIL_EXTRAS, None)
            .set(Message::STATUS, "canceled".to_owned())
            .filter(Message::USER_ID.eq(Some(user)))
            .filter(Message::STATUS.is_in([
                "queued".to_owned(),
                "batched".to_owned(),
                "failed".to_owned(),
            ]))
            .exec()
            .await?;
        transaction
            .update::<Message>()
            .set(Message::ADDRESS, None)
            .set(Message::PARAMS, "{}".to_owned())
            .set(Message::MAIL_EXTRAS, None)
            .filter(Message::USER_ID.eq(Some(user)))
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(())
    }
}

/// Nghe `auth.user_deleted` — cả khi module đang tắt.
pub(crate) struct UserDeletedListener;

#[autoxide_kernel::async_trait]
impl EventHandler for UserDeletedListener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        match deleted_user(event) {
            Some(user) => NotificationsService::erase_user(&event.tenant, user).await,
            None => Ok(()),
        }
    }
}
