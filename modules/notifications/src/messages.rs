//! Gửi thông báo qua REST / MCP (cùng permission) và xem nhật ký gửi.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::api::{Channel, Notification, Outcome, Reason};
use crate::entity::Message;
use crate::permissions::{MESSAGES_READ, SEND};
use crate::service::{NotificationsService, kind_unknown};

/// Bộ lọc nhật ký gửi.
#[derive(Debug, Clone, Default)]
pub(crate) struct MessageFilter {
    pub kind: Option<String>,
    pub status: Option<String>,
    pub channel: Option<String>,
    pub user_id: Option<Uuid>,
}

const STATUSES: [&str; 5] = ["queued", "sent", "failed", "skipped", "canceled"];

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
        self.notify(tenant, notification).await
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
                    "must be `email`, `sms`, `zns`, `web_push`, `in_app` or `mobile_push`",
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
}
