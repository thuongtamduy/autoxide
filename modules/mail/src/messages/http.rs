//! Endpoint nhật ký thư, dưới `/api/v1/mail/messages`. Handler chỉ lấy dữ liệu vào, gọi service, trả envelope;
//! permission do service kiểm.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Params, Path, Query, Routes, Schema, State, endpoint};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::entity::MailMessage;
use super::{MessageFilter, MessageLog};

pub(crate) fn routes(service: Arc<MessageLog>) -> Routes {
    routes![list_mail_messages, get_mail_message].with_state(service)
}

/// One recipient of an outgoing mail of this tenant: who it went to (masked), what it was, and what happened to it.
/// Its subject and body are never kept.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct MailMessageResponse {
    /// Id of the mail (also the id of the job that sends it).
    id: Uuid,
    /// The recipient, masked: the first letter and the domain. `null` when the sender marked the recipient private
    /// (e.g. a mail about a personal data request to a person without an account): such a row never shows or matches
    /// an address, not even through the `email` filter.
    #[schema(example = "a***@example.com")]
    recipient: Option<String>,
    /// What the mail was, from the sender's key, e.g. `auth.password_reset`; `null` when the sender gave no key.
    #[schema(example = "auth.password_reset")]
    template: Option<String>,
    /// `queued` (in the queue), `waiting` (held by the tenant's sending limit, goes out when the limit allows),
    /// `sent`, `failed` (every attempt failed), `bounced` (refused for good by the receiving server, or reported as
    /// bounced by the mail provider), `complained` (the recipient reported it as spam) or `skipped` (not sent: the
    /// address is suppressed).
    #[schema(example = "sent")]
    status: String,
    /// The status the receiving server or the mail provider gave, e.g. `550 5.1.1`; `null` when none was given.
    #[schema(example = "550 5.1.1")]
    provider_code: Option<String>,
    /// Which recipient of the mail this row is: `to`, `cc` or `bcc`. A mail with copies has one row per recipient;
    /// a `bcc` row is visible only to holders of `mail.messages.read`, never to the other recipients.
    #[schema(example = "to")]
    copy: String,
    /// Why the mail failed on this server's side, e.g. `mail.attachment_unavailable` (an attached file was deleted or
    /// the sender may no longer view it) or `mail.recipient_forgotten` (a private recipient's address was deleted
    /// before the mail could be sent); `null` otherwise.
    failure: Option<String>,
    /// When the mail was queued.
    created_at: Timestamp,
    /// When the status last changed.
    updated_at: Timestamp,
    /// When the receiving server accepted the mail.
    sent_at: Option<Timestamp>,
}

impl From<MailMessage> for MailMessageResponse {
    fn from(row: MailMessage) -> Self {
        MailMessageResponse {
            id: row.id,
            // Rỗng: người nhận riêng tư (`crate::private`).
            recipient: (!row.recipient.is_empty()).then_some(row.recipient),
            template: row.template,
            status: row.status,
            provider_code: row.provider_code,
            copy: row.copy,
            failure: row.failure,
            created_at: row.created_at,
            updated_at: row.updated_at,
            sent_at: row.sent_at,
        }
    }
}

/// Filters of the mail log.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct MessageQuery {
    /// Only mail with this status: `queued`, `waiting`, `sent`, `failed`, `bounced`, `complained` or `skipped`.
    status: Option<String>,
    /// Only mail queued at or after this time (RFC 3339).
    since: Option<Timestamp>,
    /// Only mail queued before this time (RFC 3339).
    until: Option<Timestamp>,
    /// Only mail to this address (any case; `Name <address>` is accepted). Never matches a mail whose recipient is
    /// private.
    email: Option<String>,
}

impl From<MessageQuery> for MessageFilter {
    fn from(query: MessageQuery) -> Self {
        MessageFilter {
            status: query.status,
            since: query.since,
            until: query.until,
            email: query.email,
        }
    }
}

/// List this tenant's outgoing mail.
///
/// Requires `mail.messages.read`. One row per mail: masked recipient, template, status and provider code — never
/// the subject or body. Answers "did the password reset mail to ada@example.com go out":
/// `?email=ada@example.com`; `?status=waiting` shows mail held by the tenant's sending limit. Rows are kept for
/// `AUTOXIDE_MAIL_MESSAGE_RETENTION_DAYS` days. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/messages",
    permission = "mail.messages.read",
    operation_id = "list_mail_messages",
    params(MessageQuery, PageQuery),
    responses(
        (status = 200, description = "One page of the mail log.", body = Page<MailMessageResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `mail.messages.read`; code `permission_denied`.", body = Problem),
        (status = 422, description = "`status`, `email` or the time range is invalid, or a paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_mail_messages(
    State(service): State<Arc<MessageLog>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<MessageQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<MailMessageResponse>, Error> {
    // Kiểm quyền trước khi đọc tham số trang: người không có quyền nhận 403, không phải 422.
    principal.require(&super::MESSAGES_READ)?;
    let page = PageRequest::try_from(page)?;
    let page = service.list(&tenant, &principal, &filter.into(), &page).await?;
    Ok(page.map(MailMessageResponse::from))
}

/// Get one mail of the log.
///
/// Requires `mail.messages.read`.
#[endpoint(
    get,
    path = "/messages/{id}",
    permission = "mail.messages.read",
    operation_id = "get_mail_message",
    params(("id" = Uuid, Path, description = "Id of the mail.")),
    responses(
        (status = 200, description = "The mail.", body = Data<MailMessageResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `mail.messages.read`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such mail in this tenant's log; code `mail.message_not_found`.", body = Problem),
    )
)]
async fn get_mail_message(
    State(service): State<Arc<MessageLog>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<MailMessageResponse>, Error> {
    Ok(Data { data: service.get(&tenant, &principal, id).await?.into() })
}
