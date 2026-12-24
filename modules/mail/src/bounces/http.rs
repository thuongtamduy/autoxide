//! Endpoint sổ thư bị dội, dưới `/api/v1/mail/bounces`. Handler chỉ lấy dữ liệu vào, gọi service, trả envelope;
//! permission do service kiểm.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Bounce, BounceFilter, BounceStats, Bounces};
use crate::api::{Feedback, FeedbackKind, FeedbackOutcome};

pub(crate) fn routes(service: Arc<Bounces>) -> Routes {
    // Người nhận từ chối thư (khiếu nại, xin chặn): ghi được cả khi khách chỉ đọc.
    let refusals = routes![suppress_mail_address, record_mail_feedback].allowed_while_read_only();
    routes![
        list_mail_bounces,
        get_mail_bounce_stats,
        get_mail_bounce,
        delete_mail_bounce,
        release_mail_bounce,
    ]
    .merge(refusals)
    .with_state(service)
}

/// A mail address of this tenant that bounced, drew a spam complaint or was suppressed by hand: how
/// often, why, and whether mail to it is suppressed.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct BounceResponse {
    id: Uuid,
    /// The address, in lower case.
    #[schema(example = "ada@example.com")]
    email: String,
    /// Hard bounces since the record was created: the receiving server refused the address
    /// itself (SMTP enhanced status 5.1.x or 5.2.x).
    hard_bounces: u32,
    /// Hard bounces counted towards suppression; back to 0 when the address is released.
    strikes: u32,
    /// SMTP status of the last hard bounce, e.g. `550 5.1.1` (`provider` when a provider reported it without
    /// one); `null` when the address never bounced.
    #[schema(example = "550 5.1.1")]
    last_code: Option<String>,
    /// Spam complaints a mail provider reported for this address.
    complaints: u32,
    last_complaint_at: Option<Timestamp>,
    /// When the record was created.
    first_seen_at: Timestamp,
    /// The last bounce, complaint or manual suppression; the retention period counts from here (or from the
    /// last skipped mail, whichever is later). A record suppressed because of a complaint or by hand is kept
    /// until it is released or deleted.
    last_event_at: Timestamp,
    /// Whether mail to this address is suppressed: new mail to it is not sent.
    suppressed: bool,
    suppressed_at: Option<Timestamp>,
    /// Why the address is suppressed: `bounces` (hard bounces reached `AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT`),
    /// `complaint` (the recipient reported mail as spam) or `manual`; `null` when not suppressed.
    #[schema(example = "bounces")]
    suppressed_reason: Option<String>,
    /// Mails not sent because the address was suppressed.
    skipped: u32,
    last_skipped_at: Option<Timestamp>,
    /// What the last skipped mail was, from the sender's key, e.g. `auth.password_reset`.
    #[schema(example = "auth.password_reset")]
    last_skipped_source: Option<String>,
    released_at: Option<Timestamp>,
    /// The user who last took the address off the suppression list.
    released_by: Option<Uuid>,
}

fn count(value: i32) -> u32 {
    u32::try_from(value).unwrap_or(0)
}

impl From<Bounce> for BounceResponse {
    fn from(bounce: Bounce) -> Self {
        let row = bounce.row;
        BounceResponse {
            id: row.id,
            email: row.address,
            hard_bounces: count(row.hard_count),
            strikes: count(row.strikes),
            last_code: (!row.last_code.is_empty()).then_some(row.last_code),
            complaints: count(row.complaint_count),
            last_complaint_at: row.last_complaint_at,
            first_seen_at: row.first_at,
            last_event_at: row.last_at,
            suppressed: row.suppressed_at.is_some(),
            suppressed_at: row.suppressed_at,
            suppressed_reason: row.suppressed_reason,
            skipped: count(row.skipped_count),
            last_skipped_at: row.last_skipped_at,
            last_skipped_source: row.last_skipped_source,
            released_at: row.released_at,
            released_by: row.released_by,
        }
    }
}

/// Filters of the bounce list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct BounceQuery {
    /// Only this address (any case; `Name <address>` is accepted).
    email: Option<String>,
    /// `true`: only suppressed addresses; `false`: only those still mailed.
    suppressed: Option<bool>,
}

/// Bounce figures of this tenant.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct BounceStatsResponse {
    /// Addresses with a bounce record.
    addresses: u64,
    /// Addresses whose mail is suppressed.
    suppressed: u64,
    /// Addresses that bounced in the last 30 days.
    bounced_last_30_days: u64,
    /// Addresses that had a mail skipped (suppressed) in the last 30 days.
    skipped_last_30_days: u64,
}

impl From<BounceStats> for BounceStatsResponse {
    fn from(stats: BounceStats) -> Self {
        BounceStatsResponse {
            addresses: stats.addresses,
            suppressed: stats.suppressed,
            bounced_last_30_days: stats.bounced_last_30_days,
            skipped_last_30_days: stats.skipped_last_30_days,
        }
    }
}

/// List the mail addresses of this tenant that bounced.
///
/// Requires `mail.bounces.read`. Answers "did mail to this address bounce, and why":
/// `?email=ada@example.com`. An address that hard-bounced `AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT` times
/// is suppressed (`suppressed: true`): new mail to it is not sent, and each skipped mail is
/// counted. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/bounces",
    permission = "mail.bounces.read",
    operation_id = "list_mail_bounces",
    params(BounceQuery, PageQuery),
    responses(
        (status = 200, description = "One page of bounce records.", body = Page<BounceResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `mail.bounces.read`; code `permission_denied`.", body = Problem),
        (status = 422, description = "`email` is not a mail address, or a paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_mail_bounces(
    State(service): State<Arc<Bounces>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<BounceQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<BounceResponse>, Error> {
    // Kiểm quyền trước khi đọc tham số trang: người không có quyền nhận 403, không phải 422.
    principal.require(&super::BOUNCES_READ)?;
    let filter = BounceFilter { email: filter.email, suppressed: filter.suppressed };
    let page = service.list(&tenant, &principal, &filter, &PageRequest::try_from(page)?).await?;
    Ok(page.map(BounceResponse::from))
}

/// Get bounce figures of this tenant.
///
/// Requires `mail.bounces.read`.
#[endpoint(
    get,
    path = "/bounces/stats",
    permission = "mail.bounces.read",
    operation_id = "get_mail_bounce_stats",
    responses(
        (status = 200, description = "The figures.", body = Data<BounceStatsResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `mail.bounces.read`; code `permission_denied`.", body = Problem),
    )
)]
async fn get_mail_bounce_stats(
    State(service): State<Arc<Bounces>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<BounceStatsResponse>, Error> {
    Ok(Data { data: service.stats(&tenant, &principal).await?.into() })
}

/// Get one bounce record.
///
/// Requires `mail.bounces.read`.
#[endpoint(
    get,
    path = "/bounces/{id}",
    permission = "mail.bounces.read",
    operation_id = "get_mail_bounce",
    params(("id" = Uuid, Path, description = "Id of the bounce record.")),
    responses(
        (status = 200, description = "The record.", body = Data<BounceResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `mail.bounces.read`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such record in this tenant; code `mail.bounce_not_found`.", body = Problem),
    )
)]
async fn get_mail_bounce(
    State(service): State<Arc<Bounces>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<BounceResponse>, Error> {
    Ok(Data { data: service.get(&tenant, &principal, id).await?.into() })
}

/// Take an address off the suppression list.
///
/// Requires `mail.bounces.manage`. New mail to the address is sent again; its strikes go back to
/// 0 (the total of hard bounces is kept). Releasing an address that is not suppressed changes
/// nothing. Use it once the address works again (the mailbox was created, the typo fixed).
#[endpoint(
    post,
    path = "/bounces/{id}/release",
    permission = "mail.bounces.manage",
    // Thư lại đi tới người có thể đã báo spam: lời gọi của AI agent chờ người duyệt.
    approval = "agent",
    operation_id = "release_mail_bounce",
    params(("id" = Uuid, Path, description = "Id of the bounce record.")),
    responses(
        (status = 200, description = "The record after the release.", body = Data<BounceResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `mail.bounces.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such record in this tenant; code `mail.bounce_not_found`.", body = Problem),
    )
)]
async fn release_mail_bounce(
    State(service): State<Arc<Bounces>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<BounceResponse>, Error> {
    Ok(Data { data: service.release(&tenant, &principal, id).await?.into() })
}

/// Delete a bounce record.
///
/// Requires `mail.bounces.manage`. Erases what is kept about the address (a data subject's
/// request); the address is no longer suppressed.
#[endpoint(
    delete,
    path = "/bounces/{id}",
    permission = "mail.bounces.manage",
    approval = "agent",
    operation_id = "delete_mail_bounce",
    params(("id" = Uuid, Path, description = "Id of the bounce record.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `mail.bounces.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such record in this tenant; code `mail.bounce_not_found`.", body = Problem),
    )
)]
async fn delete_mail_bounce(
    State(service): State<Arc<Bounces>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    service.delete(&tenant, &principal, id).await?;
    Ok(NoContent)
}

/// An address to suppress.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SuppressRequest {
    /// The address (any case; `Name <address>` is accepted).
    #[schema(example = "ada@example.com")]
    pub(crate) email: String,
}

/// Suppress a mail address by hand.
///
/// Requires `mail.bounces.manage`. New mail to the address is not sent (each skipped mail is
/// counted on the record), until the address is released (`POST /bounces/{id}/release`). Use it
/// when the owner of an address asks for no more mail from this tenant. An address suppressed for bounces gets the reason
/// `manual` (it is then kept suppressed until released); one suppressed by hand or after a complaint does not change.
#[endpoint(
    post,
    path = "/bounces/suppress",
    permission = "mail.bounces.manage",
    operation_id = "suppress_mail_address",
    request_body = SuppressRequest,
    responses(
        (status = 200, description = "The record of the address, now suppressed.", body = Data<BounceResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `mail.bounces.manage`; code `permission_denied`.", body = Problem),
        (status = 422, description = "`email` is not a mail address; see `errors`.", body = Problem),
    )
)]
async fn suppress_mail_address(
    State(service): State<Arc<Bounces>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(request): ValidJson<SuppressRequest>,
) -> Result<Data<BounceResponse>, Error> {
    Ok(Data { data: service.suppress(&tenant, &principal, &request.email).await?.into() })
}

// Điều nhà cung cấp báo. Không `///` ở kiểu: doc kiểu + doc trường thành `allOf`, tool MCP mất mô tả trường.
#[derive(Debug, Clone, Copy, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FeedbackKindInput {
    // Nghĩa từng giá trị ghi ở trường `kind` (doc trên biến thể làm schema thành `oneOf`, tool MCP mất mô tả trường).
    HardBounce,
    Complaint,
}

/// One report from a mail provider about one recipient address.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FeedbackRequest {
    /// The recipient address.
    #[schema(example = "ada@example.com")]
    pub(crate) email: String,
    /// `hard_bounce`: the address itself was refused for good (no such mailbox or domain); do not send soft bounces.
    /// `complaint`: the recipient reported a mail as spam.
    pub(crate) kind: FeedbackKindInput,
    /// The status the provider gave, e.g. `550 5.1.1`; at most 20 characters are kept.
    #[validate(length(max = 100))]
    pub(crate) code: Option<String>,
    /// The `Message-ID` header of the mail the report is about (`<…@…>`, brackets optional), as the provider or
    /// the bounce message gives it. Set: the report applies to that mail of this tenant; a `Message-ID` naming another
    /// tenant, or not of the form this server writes, is `404 mail.message_not_found` (nothing recorded); one naming
    /// this tenant but no mail to `email` sent under it still in the log: a complaint is recorded by address only, a hard
    /// bounce is ignored (answered as a first hard bounce). Unset: the most recent mail delivered to `email`.
    #[validate(length(max = 300))]
    pub(crate) message_id: Option<String>,
}

impl From<FeedbackRequest> for Feedback {
    fn from(request: FeedbackRequest) -> Self {
        let kind = match request.kind {
            FeedbackKindInput::HardBounce => FeedbackKind::HardBounce,
            FeedbackKindInput::Complaint => FeedbackKind::Complaint,
        };
        let mut feedback = Feedback::new(request.email, kind);
        if let Some(code) = request.code {
            feedback = feedback.code(code);
        }
        if let Some(message_id) = request.message_id {
            feedback = feedback.message_id(message_id);
        }
        feedback
    }
}

/// What recording a report did.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct FeedbackResponse {
    /// Whether this report made the address suppressed (it was not before). For a hard bounce of a mail with a
    /// private recipient, or one naming (by `message_id`) a mail of this tenant with no copy to `email` in the log
    /// (cleared, sent to another address, not marked sent yet), what a first hard bounce of an address answers.
    pub(crate) suppressed: bool,
}

impl From<FeedbackOutcome> for FeedbackResponse {
    fn from(outcome: FeedbackOutcome) -> Self {
        FeedbackResponse { suppressed: outcome.suppressed }
    }
}

/// Record what a mail provider reported about a recipient.
///
/// Requires `mail.feedback.write`; meant for a provider connector running outside the server (with an
/// API key), which checks the provider's webhook signature and translates its payload into this
/// neutral shape. A connector inside the server calls the `MailFeedback` trait instead. A
/// `hard_bounce` counts like a hard bounce seen while sending (suppressed after
/// `AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT`, at least 24 hours apart); a `complaint` suppresses the
/// address at once. Sending the same report again is safe. With `message_id`, the report reaches exactly that
/// mail of this tenant; a mail of another tenant is never touched (a connector of the server's own SMTP server, shared
/// by every tenant, uses the `MailFeedback::record_for_message` trait method inside the server instead).
#[endpoint(
    post,
    path = "/feedback",
    permission = "mail.feedback.write",
    operation_id = "record_mail_feedback",
    request_body = FeedbackRequest,
    responses(
        (status = 200, description = "Recorded.", body = Data<FeedbackResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `mail.feedback.write`; code `permission_denied`.", body = Problem),
        (status = 404, description = "`message_id` names another tenant or is not of the form this server writes; code `mail.message_not_found`. Nothing was recorded.", body = Problem),
        (status = 422, description = "`email` is not a mail address, `message_id` is not a `Message-ID`, or `kind` is unknown; see `errors`.", body = Problem),
    )
)]
async fn record_mail_feedback(
    State(service): State<Arc<Bounces>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(request): ValidJson<FeedbackRequest>,
) -> Result<Data<FeedbackResponse>, Error> {
    Ok(Data { data: service.feedback_as(&tenant, &principal, request.into()).await?.into() })
}
