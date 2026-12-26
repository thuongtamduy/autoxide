//! Yêu cầu của chủ thể dữ liệu: chính chủ gửi / xem; nhân sự ghi, xử lý, gia hạn, đóng, xuất dữ liệu.

use std::collections::BTreeMap;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::NoStore;
use autoxide_kernel::http::{Params, Path, Query, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest, SortChoicePageQuery};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Masked, Tagged};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::{GuardianInput, RequestResponse};
use crate::entity::Request;
use crate::permissions::{REQUESTS_EXPORT, REQUESTS_MANAGE, REQUESTS_READ};
use crate::request_closing::Closing;
use crate::request_contact::Contact;
use crate::request_lists::RequestFilter;
use crate::requests::{NewRequest, ReceivedRequest, RequestChanges};
use crate::service::PrivacyService;
use autoxide_kernel::i18n::Language;

/// A data subject request.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SubmitRequest {
    /// `access` (see your data), `provide` (receive a copy), `rectify` (correct), `delete`, `restrict`
    /// (restrict processing), `object` (object to processing), `withdraw_consent` or `protect` (ask for protection
    /// measures).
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
    /// Email address to tell how the request stands, kept only when `guardian` is given (a signed-in person is told in
    /// the app and by their account mail). Its owner must confirm it first through a mail (link valid 7 days, see
    /// `POST /api/v1/privacy/request-contacts/confirm`); no news is mailed there before. Deleted a day after the request
    /// closes, or when not confirmed in time.
    #[schema(format = "email")]
    pub contact_email: Option<String>,
}

/// A request a data subject made on another channel (letter, paper form, phone), recorded by staff.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecordRequestBody {
    /// The data subject: a user id, or the id of a subject without an account (`POST /api/v1/privacy/subjects/resolve`).
    pub user_id: Uuid,
    /// See `kind` of `POST /api/v1/privacy/me/requests`.
    pub kind: String,
    #[serde(default)]
    pub details: String,
    pub purpose_id: Option<Uuid>,
    /// `paper`, `call`, `sms`, `email` or `other`.
    pub channel: String,
    /// When it was received (deadlines count from it); default now. Not in the future, not more than a year ago.
    pub received_at: Option<Timestamp>,
    /// A parent, guardian or legal representative who made the request; omitted: the person themselves. Required for
    /// a child (by the birth date recorded) or a person with a legal representative recorded, except to withdraw
    /// consent, restrict or object.
    pub guardian: Option<GuardianInput>,
    /// Email address to tell how the request stands, for a person without an account or the parent or guardian who
    /// made it (ignored for a user without `guardian`). Unless it is the subject's own address on record (and no
    /// `guardian`), its owner must confirm it first through a mail (link valid 7 days, see
    /// `POST /api/v1/privacy/request-contacts/confirm`); no news is mailed there before. Never returned; deleted a day
    /// after the request closes, or when not confirmed in time.
    #[schema(format = "email")]
    pub contact_email: Option<String>,
}

/// Changes to an open request; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateRequestBody {
    /// The staff member handling it.
    pub assignee_id: Option<Uuid>,
    /// A processor or third party must act too: the longer legal deadline applies.
    pub third_parties: Option<bool>,
    /// `true`: the first answer was sent to the subject (status `in_progress`).
    pub responded: Option<bool>,
}

/// The one extension the law allows.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExtendRequest {
    /// Days to add, at most what the rules allow for this kind (`max_extension_days`).
    pub days: i32,
    /// Why, as told to the subject; 1 to 1000 characters.
    pub reason: String,
}

/// The data a module keeps about the subject, by module name (`auth`: profile, roles, sessions…).
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SubjectDataResponse {
    /// One entry per module that keeps personal data, named after the module.
    #[schema(value_type = Object)]
    pub modules: BTreeMap<String, Value>,
}

/// How a request ends.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CloseRequest {
    /// `completed` (done) or `rejected` (not done, for a reason the law allows).
    #[schema(example = "completed")]
    pub outcome: String,
    /// What was done, or why not; 1 to 5000 characters.
    pub resolution: String,
    /// For `rejected`: the legal ground it is refused on, one of `legal_bases` whose `refuses` lists the kind, in
    /// `GET /api/v1/privacy/rules` (e.g. `contract`, `legal_obligation`; `others_rights` for `delete` only).
    /// Required to refuse a `delete`, `withdraw_consent`, `restrict` or `object` request: the law lets those be refused
    /// only on such a ground. Not allowed with `completed` or another kind.
    #[schema(example = "legal_obligation")]
    pub refusal_basis: Option<String>,
}

/// Why a completed restriction or objection is lifted.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LiftRequest {
    /// Why processing may resume (e.g. the subject withdrew the request); 1 to 1000 characters.
    pub reason: String,
}

/// Why staff confirm the address left with a request for its owner.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConfirmContactRequest {
    /// How staff know the address is theirs (e.g. the parent came in person and showed it); 1 to 1000 characters.
    pub reason: String,
}

/// Which requests to list.
#[derive(Debug, Default, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct RequestsFilter {
    /// `received`, `in_progress`, `completed`, `rejected`, `cancelled` or `lifted`.
    #[param(example = "received")]
    pub status: Option<String>,
    /// Only the requests of this data subject.
    pub user_id: Option<Uuid>,
    /// Only requests of this kind; see `kind` of `POST /api/v1/privacy/me/requests`.
    #[param(example = "delete")]
    pub kind: Option<String>,
    /// Only the requests assigned to this staff member.
    pub assignee_id: Option<Uuid>,
    /// Only open requests whose deadline to carry them out (`due_at`) is before this moment: now for overdue
    /// requests, a few days ahead for those soon due.
    pub due_before: Option<Timestamp>,
    /// `received` (the default: newest first unless `order=asc`) or `due` (by `due_at`, soonest first unless
    /// `order=desc`).
    #[param(example = "due")]
    pub sort: Option<String>,
}

/// Yêu cầu kèm phiên bản (`ETag`), cho nhân sự.
fn tagged(request: Request) -> Tagged<RequestResponse> {
    Tagged { version: request.updated_at, data: request.into() }
}

/// `contact_email` của đầu vào kèm ngôn ngữ của người gọi.
pub(super) fn contact(email: Option<String>, language: Language) -> Option<Contact> {
    email.map(|email| Contact { email, locale: Some(language.tag().to_owned()) })
}

impl SubmitRequest {
    fn into_new(self, language: Language) -> NewRequest {
        NewRequest {
            kind: self.kind,
            details: self.details,
            purpose_id: self.purpose_id,
            guardian: self.guardian.map(Into::into),
            contact: contact(self.contact_email, language),
        }
    }
}

/// Make a request about your personal data.
///
/// The server records when it was received and the legal deadlines to answer (`respond_by`) and to carry it out
/// (`due_at`). To see or download your data at once, `GET /api/v1/auth/me/export`; to delete your account at once,
/// `DELETE /api/v1/auth/me`. Any signed-in user, for themselves.
#[endpoint(
    post,
    path = "/me/requests",
    signed_in,
    request_body = SubmitRequest,
    responses(
        (status = 201, description = "Received.", body = Data<RequestResponse>),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 403, description = "The caller is a service account, which has no personal data of its own; code `privacy.not_a_person`.", body = Problem),
        (status = 404, description = "No purpose with this `purpose_id`; code `privacy.purpose_not_found`.", body = Problem),
        (status = 409, description = "The subject is a child by the birth date recorded, or has a legal representative recorded, and `guardian` is missing (`privacy.guardian_required`); or `guardian` is given for anyone else (`privacy.not_a_child`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn submit_my_request(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    ValidJson(input): ValidJson<SubmitRequest>,
) -> Result<Created<RequestResponse>, Error> {
    let request = service.submit_own_request(&tenant, &principal, input.into_new(language)).await?;
    let location = format!("/privacy/me/requests/{}", request.id);
    Ok(Created::new(location, RequestResponse::for_subject(request)))
}

/// List your requests.
///
/// Newest first unless `order=asc`. Any signed-in user, for themselves.
#[endpoint(
    get,
    path = "/me/requests",
    signed_in,
    params(PageQuery),
    responses(
        (status = 200, description = "One page of your requests.", body = Page<RequestResponse>),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn list_my_requests(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<PageQuery>,
) -> Result<Page<RequestResponse>, Error> {
    let page =
        service.list_own_requests(&tenant, &principal, &PageRequest::try_from(query)?).await?;
    Ok(page.map(RequestResponse::for_subject))
}

/// Get one of your requests.
///
/// Any signed-in user, for their own requests.
#[endpoint(
    get,
    path = "/me/requests/{id}",
    signed_in,
    params(("id" = Uuid, Path, description = "Id of the request.")),
    responses(
        (status = 200, description = "The request.", body = Data<RequestResponse>),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 404, description = "You have no request with this id; code `privacy.request_not_found`.", body = Problem),
    )
)]
pub(super) async fn get_my_request(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<RequestResponse>, Error> {
    let request = service.get_request(&tenant, &principal, id).await?;
    if request.user_id != principal.user_id() {
        return Err(crate::requests::request_not_found(id));
    }
    Ok(Data { data: RequestResponse::for_subject(request) })
}

/// Record a request a data subject made on another channel.
///
/// For a person with or without an account (find or register the latter with `POST /api/v1/privacy/subjects/resolve`),
/// received in person, on paper, by phone or mail; with `guardian`, made by a parent or guardian for a child. Deadlines
/// count from `received_at`. Requires `privacy.requests.manage` for the whole tenant.
#[endpoint(
    post,
    path = "/requests",
    permission = "privacy.requests.manage",
    request_body = RecordRequestBody,
    responses(
        (status = 201, description = "Recorded.", body = Data<RequestResponse>),
        (status = 403, description = "Missing permission `privacy.requests.manage` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "No purpose with this `purpose_id` (`privacy.purpose_not_found`), or `user_id` names an erased subject or a deleted account (`privacy.subject_not_found`).", body = Problem),
        (status = 409, description = "The subject is a child by the birth date recorded, or has a legal representative recorded, and `guardian` is missing (`privacy.guardian_required`); or `guardian` is given for anyone else (`privacy.not_a_child`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn record_privacy_request(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    ValidJson(input): ValidJson<RecordRequestBody>,
) -> Result<Created<RequestResponse>, Error> {
    principal.require(&REQUESTS_MANAGE)?;
    let received = ReceivedRequest {
        user_id: input.user_id,
        request: NewRequest {
            kind: input.kind,
            details: input.details,
            purpose_id: input.purpose_id,
            guardian: input.guardian.map(Into::into),
            contact: contact(input.contact_email, language),
        },
        channel: input.channel,
        received_at: input.received_at,
    };
    let request = service.record_request(&tenant, &principal, received).await?;
    Ok(Created::new(format!("/privacy/requests/{}", request.id), request.into()))
}

/// List the data subject requests.
///
/// Requires `privacy.requests.read` for the whole tenant. Newest first by default; `sort=due` puts the soonest
/// deadline first. Filter by `status`, `user_id`, `kind`, `assignee_id`, or `due_before` (open requests due before a
/// moment: overdue, or soon due).
#[endpoint(
    get,
    path = "/requests",
    permission = "privacy.requests.read",
    params(SortChoicePageQuery, RequestsFilter),
    responses(
        (status = 200, description = "One page of requests.", body = Page<RequestResponse>),
        (status = 403, description = "Missing permission `privacy.requests.read` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 422, description = "`status`, `kind`, `sort` or a paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn list_privacy_requests(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<SortChoicePageQuery>,
    Query(filter): Query<RequestsFilter>,
) -> Result<Page<RequestResponse>, Error> {
    principal.require(&REQUESTS_READ)?;
    let filter = RequestFilter {
        status: filter.status,
        user_id: filter.user_id,
        kind: filter.kind,
        assignee_id: filter.assignee_id,
        due_before: filter.due_before,
        sort: filter.sort,
    };
    let page = service.list_requests(&tenant, &principal, filter, query).await?;
    Ok(page.map(RequestResponse::from))
}

/// Get a data subject request.
///
/// Requires `privacy.requests.read` for the whole tenant.
#[endpoint(
    get,
    path = "/requests/{id}",
    permission = "privacy.requests.read",
    params(("id" = Uuid, Path, description = "Id of the request.")),
    responses(
        (status = 200, description = "The request.", body = Data<RequestResponse>, etag),
        (status = 403, description = "Missing permission `privacy.requests.read`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No request with this id you may see; code `privacy.request_not_found`.", body = Problem),
    )
)]
pub(super) async fn get_privacy_request(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Masked<Tagged<RequestResponse>>, Error> {
    principal.require(&REQUESTS_READ)?;
    let request = service.get_request(&tenant, &principal, id).await?;
    let reduced = crate::service::reads_as_subject(&principal, request.user_id, &REQUESTS_READ);
    let version = request.updated_at;
    let data = RequestResponse::for_reader(&principal, request);
    Ok(Masked::new(reduced, Tagged { version, data }))
}

/// Assign a request, mark that third parties must act, or record the first answer.
///
/// Requires `privacy.requests.manage` for the whole tenant. Deadlines are computed again from the rules.
#[endpoint(
    patch,
    path = "/requests/{id}",
    permission = "privacy.requests.manage",
    params(("id" = Uuid, Path, description = "Id of the request."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the record since; otherwise `412`.")),
    request_body = UpdateRequestBody,
    responses(
        (status = 200, description = "The request after the change.", body = Data<RequestResponse>, etag),
        (status = 403, description = "Missing permission `privacy.requests.manage` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "No request with this id; code `privacy.request_not_found`.", body = Problem),
        (status = 409, description = "The request is closed; code `privacy.request_closed`.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it. Get it again and retry; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn update_privacy_request(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateRequestBody>,
) -> Result<Tagged<RequestResponse>, Error> {
    principal.require(&REQUESTS_MANAGE)?;
    let expected = if_match.expected()?;
    let changes = RequestChanges {
        assignee_id: input.assignee_id,
        third_parties: input.third_parties,
        responded: input.responded,
    };
    let request = service.update_request(&tenant, &principal, id, changes, expected).await?;
    Ok(tagged(request))
}

/// Extend the deadline of a request, once.
///
/// Requires `privacy.requests.manage` for the whole tenant. Tell the subject the reason.
#[endpoint(
    post,
    path = "/requests/{id}/extend",
    permission = "privacy.requests.manage",
    params(("id" = Uuid, Path, description = "Id of the request."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the record since; otherwise `412`.")),
    request_body = ExtendRequest,
    responses(
        (status = 200, description = "The request with its new deadline.", body = Data<RequestResponse>, etag),
        (status = 403, description = "Missing permission `privacy.requests.manage` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "No request with this id; code `privacy.request_not_found`.", body = Problem),
        (status = 409, description = "Already extended (`privacy.request_already_extended`), or closed (`privacy.request_closed`).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it. Get it again and retry; code `precondition_failed`.", body = Problem),
        (status = 422, description = "`days` is out of range or `reason` is empty; see `errors`.", body = Problem),
    )
)]
pub(super) async fn extend_privacy_request(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<ExtendRequest>,
) -> Result<Tagged<RequestResponse>, Error> {
    principal.require(&REQUESTS_MANAGE)?;
    let expected = if_match.expected()?;
    let request =
        service.extend_request(&tenant, &principal, id, input.days, input.reason, expected).await?;
    Ok(tagged(request))
}

/// Close a request as completed or rejected.
///
/// Closing a completed `withdraw_consent` request also withdraws the consents recorded before it, for its `purpose_id` or,
/// without one, for every purpose; a consent given after the request is the newer answer and stays. A `delete` request is carried out by
/// deleting the account (`DELETE /api/v1/auth/users/{id}` for staff, `DELETE /api/v1/auth/end-users/{id}` for an end
/// user) or, for a person without one, erasing the subject (`POST /api/v1/privacy/subjects/{id}/erase`); each closes the
/// person's open requests by itself. Closing it here as `completed` is for a deletion done in part. A closed request
/// cannot be reopened. Requires
/// `privacy.requests.manage` for the whole tenant. An AI agent's call waits for a person's approval (202).
#[endpoint(
    post,
    path = "/requests/{id}/close",
    permission = "privacy.requests.manage",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the request."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the record since; otherwise `412`.")),
    request_body = CloseRequest,
    responses(
        (status = 200, description = "The closed request.", body = Data<RequestResponse>, etag),
        (status = 403, description = "Missing permission `privacy.requests.manage` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "No request with this id; code `privacy.request_not_found`.", body = Problem),
        (status = 409, description = "Already closed; code `privacy.request_closed`.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it. Get it again and retry; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn close_privacy_request(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<CloseRequest>,
) -> Result<Tagged<RequestResponse>, Error> {
    principal.require(&REQUESTS_MANAGE)?;
    let expected = if_match.expected()?;
    let closing = Closing {
        outcome: input.outcome,
        resolution: input.resolution,
        refusal_basis: input.refusal_basis,
    };
    let request = service.close_request(&tenant, &principal, id, closing, expected).await?;
    Ok(tagged(request))
}

/// Lift a completed restriction or objection.
///
/// For a `restrict` or `object` request closed as `completed`: processing for its purpose (or every purpose) may resume.
/// The status becomes `lifted`, with who, when and why; `privacy.processing_resumed` tells other modules. Calling it
/// again returns the request unchanged. Requires `privacy.requests.manage` for the whole tenant. An AI agent's call
/// waits for a person's approval (202).
#[endpoint(
    post,
    path = "/requests/{id}/lift",
    permission = "privacy.requests.manage",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the request."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the record since; otherwise `412`.")),
    request_body = LiftRequest,
    responses(
        (status = 200, description = "The lifted request.", body = Data<RequestResponse>, etag),
        (status = 403, description = "Missing permission `privacy.requests.manage` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "No request with this id; code `privacy.request_not_found`.", body = Problem),
        (status = 409, description = "Not a `restrict` or `object` request (`privacy.request_not_restricting`), or not `completed` (`privacy.request_not_completed`).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it. Get it again and retry; code `precondition_failed`.", body = Problem),
        (status = 422, description = "`reason` is empty or too long; see `errors`.", body = Problem),
    )
)]
pub(super) async fn lift_privacy_request(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<LiftRequest>,
) -> Result<Tagged<RequestResponse>, Error> {
    principal.require(&REQUESTS_MANAGE)?;
    let expected = if_match.expected()?;
    let request = service.lift_restriction(&tenant, &principal, id, input.reason, expected).await?;
    Ok(tagged(request))
}

/// Confirm the email address left with a request, for its owner.
///
/// For an address still `pending` (`contact_status`): staff who checked it belongs to the person who left it (a parent
/// who came in person, a call back) confirm it, with the reason. From then on it is as if its owner had confirmed it
/// from the mail: news of the request is mailed there, including an extension or closing told before. The address
/// itself is never returned. Calling it again once `confirmed` or `on_record` returns the request unchanged. Requires
/// `privacy.requests.manage` for the whole tenant. An AI agent's call waits for a person's approval (202).
#[endpoint(
    post,
    path = "/requests/{id}/contact/confirm",
    permission = "privacy.requests.manage",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the request."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the record since; otherwise `412`.")),
    request_body = ConfirmContactRequest,
    responses(
        (status = 200, description = "The request, its address `confirmed`.", body = Data<RequestResponse>, etag),
        (status = 403, description = "Missing permission `privacy.requests.manage` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "No request with this id; code `privacy.request_not_found`.", body = Problem),
        (status = 409, description = "No address waiting for confirmation: none was left, it was removed, or its time to confirm ran out; code `privacy.request_contact_missing`.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it. Get it again and retry; code `precondition_failed`.", body = Problem),
        (status = 422, description = "`reason` is empty or too long; see `errors`.", body = Problem),
    )
)]
pub(super) async fn confirm_privacy_request_contact(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<ConfirmContactRequest>,
) -> Result<Tagged<RequestResponse>, Error> {
    principal.require(&REQUESTS_MANAGE)?;
    let expected = if_match.expected()?;
    let request =
        service.confirm_contact_for(&tenant, &principal, id, input.reason, expected).await?;
    Ok(tagged(request))
}

/// Export the data of the subject of an `access` or `provide` request.
///
/// The same export the person gets from `GET /api/v1/auth/me/export`, one entry per module, to send to them.
/// Recorded in the audit log. Requires `privacy.requests.export` for the whole tenant; the request must be open.
/// The answer is not kept for replay: repeating the call with the same `Idempotency-Key` gets
/// `409 idempotency_result_not_kept`. An AI agent's call waits for a person's approval (202).
#[endpoint(
    post,
    path = "/requests/{id}/export",
    permission = "privacy.requests.export",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the request.")),
    responses(
        (status = 200, description = "The subject's data, by module.", body = Data<SubjectDataResponse>),
        (status = 403, description = "Missing permission `privacy.requests.export` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "No request with this id; code `privacy.request_not_found`.", body = Problem),
        (status = 409, description = "Not an `access` or `provide` request (`privacy.request_kind_mismatch`), closed (`privacy.request_closed`), or the subject has no account (`privacy.subject_without_account`: use `POST /privacy/subjects/{id}/export`).", body = Problem),
    )
)]
pub(super) async fn export_privacy_request_data(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoStore<Data<SubjectDataResponse>>, Error> {
    principal.require(&REQUESTS_EXPORT)?;
    let data = service.export_request_data(&tenant, &principal, id).await?;
    let modules = data.into_iter().map(|(module, value)| (module.to_owned(), value)).collect();
    Ok(NoStore(Data { data: SubjectDataResponse { modules } }))
}
