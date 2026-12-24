//! Gửi thông báo qua REST / MCP (cùng permission) và xem nhật ký gửi.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::job::EnqueueOptions;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use crate::api::{Channel, Notification, Outcome, Reason, Recipient};
use crate::entity::Message;
use crate::permissions::{MESSAGES_READ, SEND, SEND_EXTERNAL};
use crate::service::{DELIVER_ATTEMPTS, Deliver, NotificationsService, kind_unknown};

/// Bộ lọc nhật ký gửi.
#[derive(Debug, Clone, Default)]
pub(crate) struct MessageFilter {
    pub kind: Option<String>,
    pub status: Option<String>,
    pub channel: Option<String>,
    pub user_id: Option<Uuid>,
}

const STATUSES: [&str; 6] = ["queued", "batched", "sent", "failed", "skipped", "canceled"];

pub(crate) fn message_busy() -> Error {
    Error::conflict(
        "notifications.message_busy",
        "The last delivery attempt of this message is still finishing; try again in a minute.",
    )
}

/// Tin quá hạn lưu: nội dung đã bị xoá (`crate::purge`), gửi lại thì người nhận thấy câu chữ trống giá trị.
pub(crate) fn message_expired() -> Error {
    Error::conflict(
        "notifications.message_expired",
        "The content of this message was removed after its retention time, so it cannot be sent again; send a new \
         notification.",
    )
}

pub(crate) fn message_not_retryable(status: &str) -> Error {
    Error::conflict(
        "notifications.message_not_retryable",
        "Only a failed message can be sent again; this one is `{status}`.",
    )
    .with_param("status", status)
}

/// Gửi tay tới địa chỉ thô (`external`: email hay số điện thoại người nhận, cc, bcc) cần thêm
/// `notifications.send_external`; tới người dùng của khách (theo id) hay mọi quản trị viên thì không. Kiểm trên đầu vào
/// thô, trước mọi tra cứu (như `notifications.send`).
pub(crate) fn require_external(principal: &Principal, external: bool) -> Result<(), Error> {
    if external { principal.require(&SEND_EXTERNAL) } else { Ok(()) }
}

/// Tin gửi tay tới địa chỉ thô: không có người nhận trong khách mà có địa chỉ, hay email có cc / bcc. Cột phần thêm
/// không đọc được thì coi như có (chặt hơn là an toàn hơn).
fn sent_outside(row: &Message) -> bool {
    if row.reason != Reason::Manual.as_str() {
        return false;
    }
    if row.user_id.is_none() && row.address.is_some() {
        return true;
    }
    match crate::mail_extras::MailExtras::load(row.mail_extras.as_deref()) {
        Ok(extras) => !extras.cc.is_empty() || !extras.bcc.is_empty(),
        Err(_) => true,
    }
}

impl NotificationsService {
    /// Gửi theo yêu cầu của người gọi: `notifications.send` (và `notifications.send_external` khi người nhận là địa
    /// chỉ thô). Permission được kiểm TRƯỚC khi tra loại.
    pub(crate) async fn send_manual(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        mut notification: Notification,
    ) -> Result<Outcome, Error> {
        principal.require(&SEND)?;
        let raw = matches!(notification.recipient, Recipient::Email(_) | Recipient::Phone(_));
        require_external(principal, raw)?;
        notification.reason = Some(Reason::Manual);
        let kind =
            self.kinds.get(&notification.kind).ok_or_else(|| kind_unknown(&notification.kind))?;
        if kind.is_server_only() {
            return Err(crate::registry::server_only_refused());
        }
        // Gửi mọi quản trị viên: kết quả luôn rỗng. Số tin / số kênh bị bỏ của từng quản trị viên cho người chỉ có
        // `notifications.send` đếm được khách có bao nhiêu quản trị viên (và ID tin dẫn tới họ); người có
        // `notifications.messages.read` vẫn tìm tin qua nhật ký gửi (lọc `kind`, khoá `~admins:<khoá>`).
        let group = notification.recipient == Recipient::TenantAdmins;
        let outcome = self.notify(tenant, notification).await?;
        Ok(if group { Outcome::default() } else { outcome })
    }

    pub(crate) async fn list_messages(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: MessageFilter,
        page: &PageRequest,
    ) -> Result<Page<Message>, Error> {
        principal.require(&MESSAGES_READ)?;
        let mut problems = Vec::new();
        let db = tenant.db();
        let read = db.read();
        let mut select = read.find::<Message>();
        if let Some(status) = &filter.status {
            if !STATUSES.contains(&status.as_str()) {
                problems.push(
                    FieldError::new("status", "invalid", "must be one of {values}")
                        .with_param("values", STATUSES.join(", ")),
                );
            }
            select = select.filter(Message::STATUS.eq(status.clone()));
        }
        if let Some(channel) = &filter.channel {
            if Channel::parse(channel).is_none() {
                problems.push(FieldError::new(
                    "channel",
                    "invalid",
                    "must be `email`, `sms`, `web_push`, `in_app` or `mobile_push`",
                ));
            }
            select = select.filter(Message::CHANNEL.eq(channel.clone()));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        if let Some(kind) = &filter.kind {
            select = select.filter(Message::KIND.eq(kind.clone()));
        }
        if let Some(user) = filter.user_id {
            select = select.filter(Message::USER_ID.eq(Some(user)));
        }
        select.page(Message::ID, page).await
    }

    pub(crate) async fn get_message(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Message, Error> {
        principal.require(&MESSAGES_READ)?;
        tenant
            .db()
            .read()
            .find::<Message>()
            .filter(Message::ID.eq(id))
            .one()
            .await?
            .ok_or_else(crate::service::message_not_found)
    }

    /// Gửi lại một tin `failed` (vd sau khi khách sửa cấu hình nhà cung cấp): tin về `queued`, thêm job gửi mới.
    /// Tin còn đang chờ (`queued`, `batched`) trả nguyên (gọi lại vô hại); tin đã xong khác →
    /// `notifications.message_not_retryable`. Cần `notifications.send` và `notifications.messages.read`, kiểm TRƯỚC khi
    /// tra tin: kết quả là cả dòng nhật ký gửi (người nhận, địa chỉ) — chỉ `send` thì gửi `tenant_admins` rồi gửi lại
    /// từng tin là đọc được ai là quản trị viên và email của họ.
    pub(crate) async fn retry_message(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Message, Error> {
        principal.require(&SEND)?;
        principal.require(&MESSAGES_READ)?;
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<Message>()
            .filter(Message::ID.eq(id))
            .one()
            .await?
            .ok_or_else(crate::service::message_not_found)?;
        // Gửi lại tin gửi tay tới địa chỉ thô cũng là gửi ra ngoài khách: cần quyền như lúc gửi lần đầu (kể cả tin ghi
        // trước khi có permission này). Kiểm trước mọi thay đổi.
        require_external(principal, sent_outside(&row))?;
        match row.status.as_str() {
            // Tin gửi tay của loại nay chỉ máy chủ gửi (ghi trước khi loại bị chặn gửi tay): không gửi lại, để thư
            // mang lời hệ thống với nội dung người gửi tự đặt không đi ra lần nữa.
            "failed"
                if row.reason == Reason::Manual.as_str()
                    && self.kinds.get(&row.kind).is_some_and(|kind| kind.is_server_only()) =>
            {
                return Err(crate::registry::server_only_refused());
            }
            "failed" => {
                let kept = Duration::from_days(self.config.retention_days);
                if row.created_at < Timestamp::now() - kept {
                    return Err(message_expired());
                }
            }
            "queued" | "batched" => {
                transaction.commit().await?;
                return Ok(row);
            }
            other => return Err(message_not_retryable(other)),
        }
        transaction
            .update::<Message>()
            .set(Message::STATUS, "queued".to_owned())
            .set(Message::ERROR_CODE, None)
            .filter(Message::ID.eq(id))
            .filter(Message::STATUS.eq("failed".to_owned()))
            .exec()
            .await?;
        // Job cũ của tin đã xong (hoàn tất hay dead-letter): khoá chỉ giữ khi job đang chờ, nên thêm được job mới.
        // Job cũ chưa kịp ghi kết thúc (vừa đánh `failed`): không thêm được — bỏ thay đổi, báo gọi lại sau.
        let added = self
            .jobs
            .enqueue(
                &transaction,
                tenant,
                &Deliver { message_id: id },
                EnqueueOptions::default()
                    .unique_while_pending(format!("deliver:{id}"))
                    .max_attempts(DELIVER_ATTEMPTS),
            )
            .await?;
        if added.is_none() {
            return Err(message_busy());
        }
        let row = transaction.find::<Message>().filter(Message::ID.eq(id)).one().await?;
        transaction.commit().await?;
        row.ok_or_else(crate::service::message_not_found)
    }
}
