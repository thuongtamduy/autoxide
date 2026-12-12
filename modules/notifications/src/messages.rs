//! Gửi thông báo qua REST / MCP (cùng permission) và xem nhật ký gửi.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::job::EnqueueOptions;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::api::{Channel, Notification, Outcome, Reason, Recipient};
use crate::entity::Message;
use crate::mail_extras::{MailExtras, MailExtrasRequest};
use crate::permissions::{MESSAGES_READ, SEND};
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

pub(crate) fn message_not_retryable(status: &str) -> Error {
    Error::conflict(
        "notifications.message_not_retryable",
        "Only a failed message can be sent again; this one is `{status}`.",
    )
    .with_param("status", status)
}

impl NotificationsService {
    /// Gửi theo yêu cầu của người gọi: `notifications.send`. Permission được kiểm TRƯỚC khi tra loại.
    pub(crate) async fn send_manual(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        mut notification: Notification,
    ) -> Result<Outcome, Error> {
        principal.require(&SEND)?;
        notification.reason = Some(Reason::Manual);
        if self.kinds.get(&notification.kind).is_none() {
            return Err(kind_unknown(&notification.kind));
        }
        if crate::registry::is_automatic(&notification.kind) {
            return Err(Error::validation(vec![FieldError::new(
                "kind",
                "automatic",
                "is sent by the server itself when the event happens; it cannot be sent by hand",
            )]));
        }
        self.notify(tenant, notification).await
    }

    /// Gửi tay chỉ qua email, kèm cc / bcc / đính kèm (`crate::mail_extras`). Permission kiểm TRƯỚC mọi bước tra cứu;
    /// file đính kèm kiểm bằng quyền người gọi, không xem được thì như không tồn tại. Mọi lỗi đầu vào báo một lần.
    pub(crate) async fn send_email_manual(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        mut notification: Notification,
        request: MailExtrasRequest,
    ) -> Result<Outcome, Error> {
        principal.require(&SEND)?;
        notification.reason = Some(Reason::Manual);
        let kind =
            self.kinds.get(&notification.kind).ok_or_else(|| kind_unknown(&notification.kind))?;
        let mut problems = Vec::new();
        if crate::registry::is_automatic(&notification.kind) {
            problems.push(FieldError::new(
                "kind",
                "automatic",
                "is sent by the server itself when the event happens; it cannot be sent by hand",
            ));
        } else if !kind.channels.contains(&Channel::Email) {
            problems.push(FieldError::new("kind", "no_email", "has no `email` channel"));
        }
        if !matches!(notification.recipient, Recipient::User(_) | Recipient::Email(_)) {
            problems.push(FieldError::new(
                "recipient",
                "invalid",
                "give exactly one of `user_id` or `email`",
            ));
        }
        let extras = MailExtras::from_request(request, principal, &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        extras.check_files(self.files.as_deref(), tenant, principal).await?;
        self.notify_email(tenant, notification, &extras).await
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
    /// `notifications.message_not_retryable`. Cần `notifications.send`, kiểm TRƯỚC khi tra tin.
    pub(crate) async fn retry_message(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Message, Error> {
        principal.require(&SEND)?;
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<Message>()
            .filter(Message::ID.eq(id))
            .one()
            .await?
            .ok_or_else(crate::service::message_not_found)?;
        match row.status.as_str() {
            "failed" => {}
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
