//! Yêu cầu của chủ thể không có tài khoản qua link trong thư (không đăng nhập), và token của link đó cho nhân sự.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    ClientInfo, Path, Query, Queued, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::http::NoStore;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::subjects::GuardianInput;
use crate::entity::Request;
use crate::permissions::REQUESTS_MANAGE;
use crate::requests::NewRequest;
use crate::service::PrivacyService;

/// The token of a request link.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct RequestTokenResponse {
    /// Put it in a link of a mail sent to the person; the page behind the link sends it with the request to
    /// `POST /api/v1/privacy/subject-requests`. Lets whoever holds it make requests for this person: send it only to
    /// the person's own address.
    pub token: String,
    /// When it stops working (30 days from now); get a new one after.
    pub expires_at: Timestamp,
}

/// A data subject request made through a request link, without an account.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SubjectRequestBody {
    /// The token from the link.
    #[schema(write_only)]
    pub token: String,
    /// See `kind` of `POST /api/v1/privacy/me/requests`.
    #[schema(example = "access")]
    pub kind: String,
    /// What you ask, up to 5000 characters.
    #[serde(default)]
    pub details: String,
    /// The purpose concerned (withdrawing consent, objecting, restricting).
    pub purpose_id: Option<Uuid>,
    /// A parent, guardian or legal representative making the request; omitted: the person themselves. Required for a
    /// child (by the birth date recorded) or a person with a legal representative recorded, except to withdraw consent,
    /// restrict or object.
    pub guardian: Option<GuardianInput>,
    /// Email address to tell how the request stands (an extension, the outcome), for the person or the parent or
    /// guardian who made it. Without `guardian` it must be the address the link was sent to (otherwise 422 on
    /// `contact_email`). With `guardian`, its owner must confirm it first through a mail (link valid 7 days, see
    /// `POST /api/v1/privacy/request-contacts/confirm`); no news is mailed there before. Never returned; deleted a day
    /// after the request closes, or when not confirmed in time. Without it, check the status with the token.
    #[schema(format = "email")]
    pub contact_email: Option<String>,
}

/// A request received through a link: what the person needs to know, nothing more.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SubjectRequestReceipt {
    /// Id of the request, to quote when contacting the sender.
    pub id: Uuid,
    pub kind: String,
    /// `received`.
    pub status: String,
    pub received_at: Timestamp,
    /// Deadline for the first answer.
    pub respond_by: Timestamp,
    /// Deadline to carry it out.
    pub due_at: Timestamp,
}

impl From<Request> for SubjectRequestReceipt {
    fn from(request: Request) -> Self {
        SubjectRequestReceipt {
            id: request.id,
            kind: request.kind,
            status: request.status,
            received_at: request.received_at,
            respond_by: request.respond_by,
            due_at: request.due_at,
        }
    }
}

/// Get the token of a link that lets a data subject without an account make requests.
///
/// Put it in a mail sent to the person's own address, so they can ask to see, correct or delete their data without an
/// account (`POST /api/v1/privacy/subject-requests`). Valid for 30 days. Users sign in instead. Requires
/// `privacy.requests.manage` for the whole tenant.
#[endpoint(
    get,
    path = "/subjects/{id}/request-token",
    permission = "privacy.requests.manage",
    params(("id" = Uuid, Path, description = "Id of the subject.")),
    responses(
        (status = 200, description = "The token.", body = Data<RequestTokenResponse>),
        (status = 403, description = "Missing permission `privacy.requests.manage` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "No subject with this id — never registered or erased; code `privacy.subject_not_found`.", body = Problem),
        (status = 409, description = "The subject is a user account; code `privacy.subject_is_user`.", body = Problem),
    )
)]
pub(super) async fn get_subject_request_token(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoStore<Data<RequestTokenResponse>>, Error> {
    principal.require(&REQUESTS_MANAGE)?;
    let issued = service.request_token_for(&tenant, &principal, id).await?;
    Ok(NoStore(Data {
        data: RequestTokenResponse { token: issued.token, expires_at: issued.expires_at },
    }))
}

/// Make a request about your personal data through the link of a mail.
///
/// Needs no account: the token of the link names the person. The server records when it was received and the legal
/// deadlines to answer (`respond_by`) and to carry it out (`due_at`); the sender answers through the address the link
/// was sent to. At most 5 open requests per person through links. `Location` names where the person sees it with the
/// same token: `POST /api/v1/privacy/subject-requests/status`.
#[endpoint(
    post,
    path = "/subject-requests",
    public,
    request_body = SubjectRequestBody,
    responses(
        (status = 201, description = "Received.", body = Data<SubjectRequestReceipt>),
        (status = 400, description = "The token is not valid for this tenant (`privacy.invalid_request_token`) or has expired (`privacy.request_token_expired`).", body = Problem),
        (status = 404, description = "No purpose with this `purpose_id`; code `privacy.purpose_not_found`.", body = Problem),
        (status = 409, description = "The person is a child by the birth date recorded, or has a legal representative recorded, and `guardian` is missing (`privacy.guardian_required`); or `guardian` is given for anyone else (`privacy.not_a_child`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 429, description = "The person already has 5 open requests made through links; code `privacy.too_many_open_requests`.", body = Problem),
    )
)]
pub(super) async fn submit_subject_request(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    language: Language,
    ValidJson(input): ValidJson<SubjectRequestBody>,
) -> Result<Created<SubjectRequestReceipt>, Error> {
    let request = NewRequest {
        kind: input.kind,
        details: input.details,
        purpose_id: input.purpose_id,
        guardian: input.guardian.map(Into::into),
        contact: super::requests::contact(input.contact_email, language),
    };
    let request = service.submit_by_token(&tenant, &input.token, request).await?;
    // Người gửi không đọc được endpoint của nhân sự: trỏ về chỗ họ xem trạng thái bằng chính token này.
    Ok(Created::new("/privacy/subject-requests/status", request.into()))
}

/// The token of a request link, to see the requests it was used for.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SubjectRequestStatusBody {
    /// The token from the link.
    #[schema(write_only)]
    pub token: String,
}

/// Where one of your requests stands: its kind, status and dates, and what you were told about an extension or the outcome.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SubjectRequestStatus {
    /// See `kind` of `POST /api/v1/privacy/me/requests`.
    pub kind: String,
    /// `received`, `in_progress`, `completed`, `rejected`, `cancelled` or `lifted` (a restriction or objection that
    /// was carried out, then lifted).
    pub status: String,
    pub received_at: Timestamp,
    /// Legal deadline for the first answer.
    pub respond_by: Timestamp,
    /// Legal deadline to carry it out, including the one extension the law allows, if used.
    pub due_at: Timestamp,
    /// When it was closed (completed, rejected or cancelled); `null` while open.
    pub closed_at: Option<Timestamp>,
    /// Days added by the one extension the law allows (0: none).
    pub extension_days: i32,
    /// Why it was extended, as written for the person.
    pub extension_reason: Option<String>,
    /// What was done, or why it was refused, as written for the person when it was closed.
    pub resolution: Option<String>,
    /// For a refused request: the legal ground (`legal_bases` in `GET /api/v1/privacy/rules`).
    pub refusal_basis: Option<String>,
}

impl From<Request> for SubjectRequestStatus {
    fn from(request: Request) -> Self {
        SubjectRequestStatus {
            kind: request.kind,
            status: request.status,
            received_at: request.received_at,
            respond_by: request.respond_by,
            due_at: request.due_at,
            closed_at: request.closed_at,
            extension_days: request.extension_days,
            extension_reason: request.extension_reason,
            resolution: request.resolution,
            refusal_basis: request.refusal_basis,
        }
    }
}

/// See where your requests stand, with the token of a request link.
///
/// Needs no account: the token of the link names the person (the same token as for
/// `POST /api/v1/privacy/subject-requests`; ask for a new link with `POST /api/v1/privacy/subject-requests/links`).
/// Lists every request about that person, newest first unless `order=asc`: kind, status, date received, legal
/// deadlines, date closed, and what staff wrote for the person about an extension or the outcome. The details of a
/// request and who made it are never shown here.
#[endpoint(
    post,
    path = "/subject-requests/status",
    public,
    request_body = SubjectRequestStatusBody,
    params(PageQuery),
    responses(
        (status = 200, description = "One page of the person's requests.", body = Page<SubjectRequestStatus>),
        (status = 400, description = "The token is not valid for this tenant (`privacy.invalid_request_token`) or has expired (`privacy.request_token_expired`).", body = Problem),
        (status = 422, description = "A value or paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn get_subject_request_status(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    Query(query): Query<PageQuery>,
    ValidJson(input): ValidJson<SubjectRequestStatusBody>,
) -> Result<NoStore<Page<SubjectRequestStatus>>, Error> {
    let page = PageRequest::try_from(query)?;
    let requests = service.requests_by_token(&tenant, &input.token, &page).await?;
    Ok(NoStore(requests.map(SubjectRequestStatus::from)))
}

/// An email address to send a request link to.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RequestLinkBody {
    /// Your email address, the one the sender knows you by.
    #[schema(example = "you@example.com")]
    pub email: String,
}

/// Ask for a new request link by email, without an account.
///
/// Always answers `202` the same way, whether or not the address is known: the address is looked up and the mail
/// sent by a background job a moment later, so neither the answer nor its timing reveals who is in the records.
/// Either way one mail in the language of `Accept-Language` goes to the address: when it belongs to a data subject
/// without an account, a link (or the token) valid for 30 days, to make requests (`POST /api/v1/privacy/subject-requests`)
/// and see where they stand (`POST /api/v1/privacy/subject-requests/status`); otherwise a mail saying the address cannot
/// be used to get one. At most 3 asks per address per day (more: still `202`, nothing sent), 10 per network and 60 for
/// the whole tenant per hour; users sign in instead.
#[endpoint(
    post,
    path = "/subject-requests/links",
    public,
    request_body = RequestLinkBody,
    responses(
        (status = 202, description = "A mail is on its way to the address: a link if it belongs to a data subject without an account, otherwise a mail saying it cannot be used to get one."),
        (status = 422, description = "`email` is not an email address; see `errors`.", body = Problem),
        (status = 429, description = "Too many asks in the last hour from this network (10, code `privacy.request_link_rate_limited`) or for this tenant (60, code `privacy.request_link_busy`; the same for every address). Wait the number of seconds in the `Retry-After` header.", body = Problem),
    )
)]
pub(super) async fn request_subject_request_link(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    language: Language,
    client: ClientInfo,
    ValidJson(input): ValidJson<RequestLinkBody>,
) -> Result<Queued, Error> {
    service.ask_request_link(&tenant, &input.email, client.ip, language).await?;
    Ok(Queued)
}

/// The token of a mail asking to confirm an email address left with a data subject request.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ContactConfirmBody {
    /// The token from the mail.
    #[schema(write_only)]
    pub token: String,
}

/// A confirmed address.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ContactConfirmed {
    /// Id of the request the address will be told about.
    pub request_id: Uuid,
}

/// Confirm the email address you left with a data subject request, without an account.
///
/// An address that is not the person's own address on record (a parent or guardian making the request, staff
/// recording it) gets only a mail asking to confirm it, with a token valid for 7 days. Until it is confirmed, no news
/// about the request (an extension, the outcome) is mailed there; an address not confirmed in time is deleted. When the
/// request already has news, it is mailed right after. Calling again after confirming answers the same.
#[endpoint(
    post,
    path = "/request-contacts/confirm",
    public,
    request_body = ContactConfirmBody,
    responses(
        (status = 200, description = "Confirmed.", body = Data<ContactConfirmed>),
        (status = 400, description = "The token is not valid for this tenant or its address was removed (`privacy.invalid_contact_token`), or it has expired (`privacy.contact_token_expired`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn confirm_request_contact(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    ValidJson(input): ValidJson<ContactConfirmBody>,
) -> Result<NoStore<Data<ContactConfirmed>>, Error> {
    let request_id = service.confirm_contact(&tenant, &input.token).await?;
    Ok(NoStore(Data { data: ContactConfirmed { request_id } }))
}
