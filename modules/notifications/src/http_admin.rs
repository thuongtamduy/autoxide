//! Route REST cho quản trị (dưới `/api/v1/notifications`): gửi thông báo, nhật ký
//! gửi, thông báo của nền tảng. Permission được kiểm trong service TRƯỚC mọi bước tra cứu hay kiểm
//! đầu vào.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{
    Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Accepted, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::api::{Notification, Outcome, Recipient};
use crate::entity::Message;
use crate::mail_extras::{MailExtras, MailExtrasRequest};
use crate::manual_email::EmailRequest;
use crate::messages::MessageFilter;
use crate::permissions::SEND;
use crate::platform::NewPlatformNotice;
use crate::service::NotificationsService;

pub(crate) fn routes(service: Arc<NotificationsService>) -> Routes {
    routes![
        send_notification,
        send_notification_email,
        list_messages,
        get_message,
        retry_message,
        send_platform_notice,
    ]
    .with_state(service)
}

// ---- Gửi và nhật ký ------------------------------------------------------------------------------

/// Who gets it: exactly one of the fields.
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[schema(as = NotificationRecipient)]
pub(crate) struct RecipientRequest {
    /// A user of the tenant (email from the account, in-app, push).
    pub user_id: Option<Uuid>,
    /// An email address.
    pub email: Option<String>,
    /// A phone number, e.g. `+84912345678`.
    pub phone: Option<String>,
    /// `true`: every active admin of the tenant. The answer is then always empty: it never tells how many admins
    /// there are, or who they are.
    #[serde(default)]
    pub tenant_admins: bool,
}

impl RecipientRequest {
    pub(crate) fn into_recipient(self) -> Result<Recipient, Error> {
        self.parse().map_err(|problem| Error::validation(vec![problem]))
    }

    /// Người nhận, hay lỗi của trường `recipient` (để bên gọi gom với lỗi khác).
    pub(crate) fn parse(self) -> Result<Recipient, FieldError> {
        let mut found = Vec::new();
        if let Some(user) = self.user_id {
            found.push(Recipient::User(user));
        }
        if let Some(email) = self.email {
            found.push(Recipient::Email(email));
        }
        if let Some(phone) = self.phone {
            found.push(Recipient::Phone(phone));
        }
        if self.tenant_admins {
            found.push(Recipient::TenantAdmins);
        }
        match found.len() {
            1 => found.pop().ok_or_else(|| {
                FieldError::new(
                    "recipient",
                    "invalid",
                    "give exactly one of `user_id`, `email`, `phone` or `tenant_admins`",
                )
            }),
            _ => Err(FieldError::new(
                "recipient",
                "invalid",
                "give exactly one of `user_id`, `email`, `phone` or `tenant_admins`",
            )),
        }
    }
}

/// A notification to send.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[schema(as = NotificationRequest)]
pub(crate) struct SendRequest {
    /// Key of a declared kind (`GET /kinds`).
    #[schema(example = "orders.order_shipped")]
    kind: String,
    recipient: RecipientRequest,
    /// Values for the `{name}` places of the text (display text only).
    #[serde(default)]
    #[schema(value_type = Object)]
    params: Value,
    /// Page opened from the notification: a path starting with `/` (preferred), or an https URL on the site host or a host in `AUTOXIDE_NOTIFICATIONS_LINK_HOSTS`. Other links are rejected.
    link: Option<String>,
    /// `en` or `vi`; default the language of the user, else English.
    locale: Option<String>,
    /// Required, unique within the kind and recipient: sending the same kind to the same recipient again with the same
    /// key sends nothing new; the same key with another kind or another recipient (`tenant_admins` counts as its own
    /// recipient) is a new notification.
    #[schema(example = "order-123-shipped")]
    dedupe_key: String,
}

/// Send a notification.
///
/// Requires `notifications.send`; a raw `email` or `phone` recipient also needs `notifications.send_external` (a
/// `user_id` or `tenant_admins` does not). Channels without
/// preference, address or provider are skipped and listed in `skipped`. Delivery runs in
/// the background; follow it with `GET /messages/{id}`. For `tenant_admins` both lists are always empty (they would
/// tell how many admins there are); with `notifications.messages.read`, find those messages with
/// `GET /messages?kind=…` (their `dedupe_key` is `~admins:<your key>`).
#[endpoint(
    post,
    path = "/messages",
    permission = "notifications.send",
    operation_id = "send_notification",
    request_body = SendRequest,
    responses(
        (status = 200, description = "What was queued and what was skipped; always empty for `tenant_admins`.", body = Data<Outcome>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing `notifications.send`, or `notifications.send_external` for a raw `email` or `phone` recipient; code `permission_denied`.", body = Problem),
        (status = 422, description = "Unknown kind (`notifications.kind_unknown`), unknown user (`notifications.recipient_unknown`), a kind the server sends by itself (`automatic` on `kind`), or an invalid value (every problem in `errors`; a `dedupe_key` starting with `~` is `reserved`).", body = Problem),
    )
)]
async fn send_notification(
    State(service): State<Arc<NotificationsService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<SendRequest>,
) -> Result<Data<Outcome>, Error> {
    // Kiểm permission trước cả khi đọc người nhận.
    principal.require(&SEND)?;
    let notification = Notification {
        kind: input.kind,
        recipient: input.recipient.into_recipient()?,
        params: input.params,
        link: input.link,
        locale: input.locale,
        dedupe_key: input.dedupe_key,
        reason: None,
    };
    Ok(Data { data: service.send_manual(&tenant, &principal, notification).await? })
}

/// A notification sent only by email, with copies and attachments.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[schema(as = NotificationEmailRequest)]
pub(crate) struct SendEmailRequest {
    /// Key of a declared kind that has the `email` channel (`GET /kinds`).
    #[schema(example = "shop.invoice_issued")]
    kind: String,
    /// Exactly one of `user_id` or `email`.
    recipient: RecipientRequest,
    /// Copy recipients (email addresses), shown to every recipient.
    #[serde(default)]
    cc: Vec<String>,
    /// Blind copy recipients (email addresses). Never shown to other recipients, nor in any response or log; only an
    /// AI agent's approval request shows them, to the people who may decide it.
    #[serde(default)]
    bcc: Vec<String>,
    /// Ids of files (module `files`) to attach; you must be able to view each of them.
    #[serde(default)]
    attachments: Vec<Uuid>,
    /// Values for the `{name}` places of the text (display text only).
    #[serde(default)]
    #[schema(value_type = Object)]
    params: Value,
    /// Page opened from the notification: a path starting with `/` (preferred), or an https URL on the site host or a host in `AUTOXIDE_NOTIFICATIONS_LINK_HOSTS`. Other links are rejected.
    link: Option<String>,
    /// `en` or `vi`; default the language of the user, else English.
    locale: Option<String>,
    /// Required, unique within the kind and recipient: sending the same kind to the same recipient again with the same
    /// key sends nothing new.
    #[schema(example = "invoice-123")]
    dedupe_key: String,
}

/// Send a notification by email with copies and attachments.
///
/// Requires `notifications.send`, and `notifications.send_external` for a raw `email` recipient, `cc` or `bcc`
/// (a `user_id` alone does not). Sends only the `email` channel of the kind, to one user or address, with
/// `cc`, `bcc` and attached files read with your rights. Every input problem is reported at once, including
/// files you cannot view and the `mail` module's limits (`AUTOXIDE_MAIL_MAX_*`). The subject and text are
/// built from the template when the request is accepted: later template changes do not change this email,
/// even when it is retried. Files are read again when sent, with your rights at that time: a file you can
/// no longer view, or one not yet cleared by the virus scan, fails the message. Copies go only with the
/// recipient's email: when it is skipped (preference off, no address), nobody gets it. `dedupe_key` is
/// unique within the kind, shared with `POST /messages`: the same kind and key used there or here returns the
/// earlier result and sends nothing new; the same key with another kind is a new notification. A kind that
/// needs the recipient's consent takes no `cc` or `bcc`. An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    post,
    path = "/messages/email",
    permission = "notifications.send",
    approval = "agent",
    operation_id = "send_notification_email",
    request_body = SendEmailRequest,
    responses(
        (status = 200, description = "What was queued and what was skipped.", body = Data<Outcome>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing `notifications.send`, or `notifications.send_external` for a raw `email` recipient, `cc` or `bcc`; code `permission_denied`.", body = Problem),
        (status = 422, description = "Invalid values, every problem at once in `errors`: an unknown kind, one without `email` or sent by the server itself (`kind`), a recipient other than one `user_id` / `email` or an unknown user (`recipient…`), `dedupe_key` (`reserved` when it starts with `~`), `link`, `params`, a malformed address (`cc[i]`, `bcc[i]`), copies for a kind that needs the recipient's consent (`cc`, `bcc`, code `consent_required`), a file that does not exist or you may not view (`attachments[i]`, code `not_found`), too many recipients or files, or files too large together (`too_many`, `too_large`).", body = Problem),
        (status = 503, description = "Attachments given but the `files` module is not running; code `notifications.attachments_unavailable`.", body = Problem),
    )
)]
async fn send_notification_email(
    State(service): State<Arc<NotificationsService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<SendEmailRequest>,
) -> Result<Data<Outcome>, Error> {
    // Mọi kiểm tra (permission trước, rồi mọi lỗi đầu vào gom một lần) ở service, chung với tool MCP.
    let request = EmailRequest {
        kind: input.kind,
        recipient: input.recipient,
        extras: MailExtrasRequest { cc: input.cc, bcc: input.bcc, attachments: input.attachments },
        params: input.params,
        link: input.link,
        locale: input.locale,
        dedupe_key: input.dedupe_key,
    };
    Ok(Data { data: service.send_email_manual(&tenant, &principal, request).await? })
}

/// One message of the send log (one notification on one channel).
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[schema(as = NotificationMessage)]
pub(crate) struct MessageResponse {
    id: Uuid,
    kind: String,
    category: String,
    /// Why the recipient gets it (`security`, `activity`, `assigned`, `mentioned`, `subscribed`, `role`, `manual`).
    reason: String,
    channel: String,
    user_id: Option<Uuid>,
    /// Email or phone number; `null` for push and in-app, after the retention time, and always for a mail of module
    /// `privacy` (a data request's outcome, a request link, an address confirmation) sent to a person without an account
    /// or a guardian.
    address: Option<String>,
    locale: String,
    /// `queued`, `batched` (an email held for the recipient's digest), `sent`, `failed`, `skipped` or
    /// `canceled` (the recipient's account was deleted before sending).
    status: String,
    /// Why it was skipped (see `NotificationSkipReason`); empty otherwise.
    skip_reason: String,
    attempts: i32,
    /// Reference of the provider; `digest:<id>` for an email sent inside the digest message `<id>`.
    provider_reference: Option<String>,
    /// Why it failed (error code of the provider…).
    error_code: Option<String>,
    dedupe_key: String,
    created_at: Timestamp,
    sent_at: Option<Timestamp>,
    /// Held back until then by the recipient's quiet hours; `null`: sent right away.
    deliver_after: Option<Timestamp>,
    /// Copy recipients of an email sent with `POST /messages/email`; emptied after the retention time. Blind copies
    /// are never shown.
    cc: Vec<String>,
    /// Ids of the files attached to an email sent with `POST /messages/email`.
    attachments: Vec<Uuid>,
}

impl From<Message> for MessageResponse {
    fn from(row: Message) -> Self {
        // Chỉ cc và ID file; bcc và bản chụp quyền người gọi không bao giờ ra ngoài.
        let (cc, attachments) = MailExtras::visible(row.mail_extras.as_deref());
        // Địa chỉ người không tài khoản / người giám hộ (thư `privacy`: kết quả yêu cầu, link yêu cầu, xác nhận địa chỉ)
        // chỉ để báo cho chính họ: người đọc nhật ký gửi (`notifications.messages.read`) không cần và không được thấy —
        // kể cả trong 2 ngày trước khi job dọn xoá cột. REST và tool MCP cùng đi qua đây.
        let address =
            if row.user_id.is_none() && crate::registry::is_private_address_kind(&row.kind) {
                None
            } else {
                row.address
            };
        MessageResponse {
            id: row.id,
            kind: row.kind,
            category: row.category,
            reason: row.reason,
            channel: row.channel,
            user_id: row.user_id,
            address,
            locale: row.locale,
            status: row.status,
            skip_reason: row.skip_reason,
            attempts: row.attempts,
            provider_reference: row.provider_reference,
            error_code: row.error_code,
            dedupe_key: row.dedupe_key,
            created_at: row.created_at,
            sent_at: row.sent_at,
            deliver_after: row.deliver_after,
            cc,
            attachments,
        }
    }
}

/// Send log filters.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct MessageQuery {
    /// Only messages of this notification kind, e.g. `orders.order_shipped`.
    kind: Option<String>,
    /// `queued`, `batched`, `sent`, `failed`, `skipped` or `canceled`.
    status: Option<String>,
    /// e.g. `email`.
    channel: Option<String>,
    /// Only messages to this user.
    user_id: Option<Uuid>,
}

/// List the send log.
///
/// Requires `notifications.messages.read` (it shows addresses). Each filter alone follows its own index; combined
/// filters have no index of their own and read more rows.
#[endpoint(
    get,
    path = "/messages",
    permission = "notifications.messages.read",
    operation_id = "list_notification_messages",
    params(MessageQuery, PageQuery),
    responses(
        (status = 200, description = "One page of messages, newest first.", body = Page<MessageResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing `notifications.messages.read`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A filter or paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_messages(
    State(service): State<Arc<NotificationsService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<MessageQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<MessageResponse>, Error> {
    principal.require(&crate::permissions::MESSAGES_READ)?;
    let filter = MessageFilter {
        kind: filter.kind,
        status: filter.status,
        channel: filter.channel,
        user_id: filter.user_id,
    };
    let page =
        service.list_messages(&tenant, &principal, filter, &PageRequest::try_from(page)?).await?;
    Ok(page.map(MessageResponse::from))
}

/// Get one message of the send log.
///
/// Requires `notifications.messages.read`.
#[endpoint(
    get,
    path = "/messages/{id}",
    permission = "notifications.messages.read",
    operation_id = "get_notification_message",
    params(("id" = Uuid, Path, description = "Id of the message.")),
    responses(
        (status = 200, description = "The message.", body = Data<MessageResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing `notifications.messages.read`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such message; code `notifications.message_not_found`.", body = Problem),
    )
)]
async fn get_message(
    State(service): State<Arc<NotificationsService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<MessageResponse>, Error> {
    Ok(Data { data: service.get_message(&tenant, &principal, id).await?.into() })
}

/// Send a failed message again.
///
/// Requires `notifications.send` and `notifications.messages.read` (the answer is the send log row), plus
/// `notifications.send_external` for a message sent by hand to a raw address or with `cc` / `bcc`. For a `failed` message (e.g. after the provider account was fixed): it goes
/// back to `queued` and is delivered in the background. A message still waiting (`queued`, `batched`) is
/// returned unchanged, so calling again is harmless.
#[endpoint(
    post,
    path = "/messages/{id}/retry",
    permission = "notifications.send",
    operation_id = "retry_notification_message",
    params(("id" = Uuid, Path, description = "Id of the message.")),
    responses(
        (status = 200, description = "The message, queued again.", body = Data<MessageResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing `notifications.send` or `notifications.messages.read`, or `notifications.send_external` for a manual message to a raw address or with `cc` / `bcc`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such message; code `notifications.message_not_found`.", body = Problem),
        (status = 409, description = "The message was sent, skipped or canceled (`notifications.message_not_retryable`), or its last attempt is still finishing (`notifications.message_busy`, try again).", body = Problem),
        (status = 422, description = "A message sent by hand of a kind only the server sends (`automatic` on `kind`).", body = Problem),
    )
)]
async fn retry_message(
    State(service): State<Arc<NotificationsService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<MessageResponse>, Error> {
    Ok(Data { data: service.retry_message(&tenant, &principal, id).await?.into() })
}

// ---- Thông báo của nền tảng ----------------------------------------------------------------------

/// A notice from the platform to the admins of every tenant.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[schema(as = PlatformNoticeRequest)]
pub(crate) struct PlatformNoticeRequest {
    /// `transactional` (admins may turn it off) or `security` (always delivered).
    #[schema(example = "transactional")]
    category: String,
    /// Title of the notice (inbox title, email subject).
    #[schema(example = "Scheduled maintenance on Sunday")]
    title: String,
    /// Text of the notice.
    body: String,
    /// Page opened from the notice: a path starting with `/` (preferred), or an https URL on the site host or a host in `AUTOXIDE_NOTIFICATIONS_LINK_HOSTS`. Other links are rejected.
    link: Option<String>,
}

impl PlatformNoticeRequest {
    pub(crate) fn into_notice(self) -> NewPlatformNotice {
        NewPlatformNotice {
            category: self.category,
            title: self.title,
            body: self.body,
            link: self.link,
        }
    }
}

/// A queued platform notice.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[schema(as = PlatformNotice)]
pub(crate) struct PlatformNoticeResponse {
    pub(crate) notice_id: Uuid,
}

/// Send a notice to the admins of every tenant.
///
/// Requires `notifications.platform_notices.send` and an account of the platform tenant. Goes in
/// the background, tenant by tenant, to the inbox and email of every active admin; running again
/// never sends twice to the same person.
#[endpoint(
    post,
    path = "/platform-notices",
    permission = "notifications.platform_notices.send",
    operation_id = "send_platform_notice",
    request_body = PlatformNoticeRequest,
    responses(
        (status = 202, description = "Queued.", body = Data<PlatformNoticeResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing `notifications.platform_notices.send` (`permission_denied`), or not an account of the platform tenant (`tenant_platform_only`).", body = Problem),
        (status = 422, description = "A value is invalid; every problem in `errors`.", body = Problem),
    )
)]
async fn send_platform_notice(
    State(service): State<Arc<NotificationsService>>,
    principal: Principal,
    ValidJson(input): ValidJson<PlatformNoticeRequest>,
) -> Result<Accepted<PlatformNoticeResponse>, Error> {
    let notice_id = service.queue_platform_notice(&principal, input.into_notice()).await?;
    Ok(Accepted(PlatformNoticeResponse { notice_id }))
}
