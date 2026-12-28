//! Mục đích, thông báo, đồng ý; bảng thời hạn luật định.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, Query, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest, page_of};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::tenancy::{TenantContext, TenantDirectory};
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{ConsentRecordResponse, ConsentStateResponse, NoticeResponse, PurposeResponse};
use crate::consent::{ConsentInput, Party};
use crate::permissions::{CONSENTS_READ, CONSENTS_RECORD, PURPOSES_MANAGE};
use crate::purposes::{NewNotice, NewPurpose, PurposeChanges};
use crate::rules::RuleVersion;
use crate::service::PrivacyService;

/// State of the routes that record an answer to a purpose: giving consent asks whether the tenant accepts writes,
/// withdrawing works at any time.
#[derive(Clone)]
pub(super) struct Answers {
    pub service: Arc<PrivacyService>,
    pub tenants: TenantDirectory,
}

impl Answers {
    /// Refuses `granted: true` while the tenant is read-only (`tenant_read_only`).
    pub(super) async fn allow(&self, tenant: &TenantContext, granted: bool) -> Result<(), Error> {
        if granted { self.tenants.ensure_writable(tenant).await } else { Ok(()) }
    }
}

/// A new processing purpose and the first version of its notice.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PurposeRequest {
    /// Stable key, unique in the tenant: 1 to 100 lowercase letters, digits, `_` or `.`.
    #[schema(example = "marketing.email")]
    pub key: String,
    /// 1 to 200 characters.
    #[schema(example = "Promotional emails")]
    pub name: String,
    /// Up to 5000 characters.
    #[serde(default)]
    pub description: String,
    /// The notice shown before consent (version 1), 1 to 20000 characters: the data processed, the purpose, who
    /// controls the data, the person's rights.
    pub notice: String,
    /// Kinds of personal data processed (up to 30), e.g. `email`.
    #[serde(default)]
    pub data_kinds: Vec<String>,
    /// Sensitive personal data is processed.
    #[serde(default)]
    pub sensitive: bool,
    /// What the processing rests on: `consent` (the default), or a case where the law needs no consent (`contract`,
    /// `legal_obligation`…; the list is `legal_bases` with `purpose: true` in `GET /api/v1/privacy/rules`). A purpose
    /// not resting on consent takes no consent, and `has_consent` answers whether processing may go on.
    #[schema(example = "consent")]
    pub legal_basis: Option<String>,
    /// Required for a basis other than `consent`, 1 to 1000 characters: the agreement, the law or the reason.
    pub basis_detail: Option<String>,
}

/// Changes to a purpose; omitted fields stay as they are. A new notice text is a new version:
/// `POST /api/v1/privacy/purposes/{id}/notices`.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdatePurposeRequest {
    /// A new key, 1 to 100 lowercase letters, digits, `_` or `.`: to resolve two purposes with the same key before
    /// merging tenants (change it at the tenant being merged). Only for a purpose turned off (or turned off in the same
    /// request). Modules that ask by the old key get `privacy.purpose_not_found` afterwards. Every consent stops
    /// counting: publish a new notice version, then ask again.
    pub key: Option<String>,
    /// A label. What a consent covers is the notice text: to change the purpose itself, publish a new notice version.
    pub name: Option<String>,
    /// A label, like `name`.
    pub description: Option<String>,
    /// `false`: take no new consent, and existing consents stop counting until it is `true` again.
    pub active: Option<bool>,
}

/// A new version of the notice of a purpose.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct NoticeRequest {
    /// 1 to 20000 characters.
    pub text: String,
    #[serde(default)]
    pub data_kinds: Vec<String>,
    #[serde(default)]
    pub sensitive: bool,
    /// `true` (default): the change matters to what the person agreed to (data, purpose, controller, rights), so
    /// consents to earlier versions stop counting and must be asked again. `false`: a wording fix only; earlier
    /// consents keep counting, unless the key changed after the previous version (then the stored `reconsent` is
    /// `true`). Must be `true` when the version adds data kinds, adds sensitive data, or the notice in use came from a
    /// merged tenant, or changes `legal_basis`.
    pub reconsent: Option<bool>,
    /// See `legal_basis` of `POST /api/v1/privacy/purposes`; omitted: the basis of the notice in use.
    pub legal_basis: Option<String>,
    /// See `basis_detail` of `POST /api/v1/privacy/purposes`; omitted: kept from the notice in use when the basis stays.
    pub basis_detail: Option<String>,
}

/// A consent or a withdrawal.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConsentRequest {
    /// `true`: consent; `false`: refuse or withdraw.
    pub granted: bool,
    /// The notice version the person read. Consent must be given to the version in use
    /// (`notice.version` of the purpose), otherwise `privacy.notice_outdated`.
    pub notice_version: i32,
    /// Your own answer: `web`, `app` or `api` (default `api`). Recorded by staff: `paper`, `call`, `sms`, `email`
    /// or `other` (required).
    pub channel: Option<String>,
    /// Recorded by staff only: proof of the answer (a document number, a call recording id), up to 500 characters.
    pub evidence: Option<String>,
}

impl ConsentRequest {
    pub(crate) fn input(self, purpose_id: Uuid, default_channel: &str) -> ConsentInput {
        ConsentInput {
            purpose_id,
            granted: self.granted,
            notice_version: self.notice_version,
            channel: self.channel.unwrap_or_else(|| default_channel.to_owned()),
            evidence: self.evidence,
            party: Party::Subject,
        }
    }
}

/// List the legal deadlines this server applies.
///
/// The deadlines of data subject requests and breach notifications, by version: each version applies from its
/// `effective_from` day (Vietnam time) and names the legal texts it follows. A request or breach keeps the version
/// of the day it was received or detected (`rule_version`). Any signed-in user.
#[endpoint(
    get,
    path = "/rules",
    signed_in,
    params(PageQuery),
    responses(
        (status = 200, description = "The rule versions, newest first unless `order=asc`.", body = Page<RuleVersion>),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn list_privacy_rules(
    State(service): State<Arc<PrivacyService>>,
    Query(query): Query<PageQuery>,
) -> Result<Page<RuleVersion>, Error> {
    let versions = service.rules.all();
    page_of(versions, |version| version.effective_from.clone(), &PageRequest::try_from(query)?)
}

/// List the purposes personal data is processed for.
///
/// Each with the notice in use, which a person reads before consenting. Any signed-in user. Newest first unless
/// `order=asc`.
#[endpoint(
    get,
    path = "/purposes",
    signed_in,
    params(PageQuery),
    responses(
        (status = 200, description = "One page of purposes.", body = Page<PurposeResponse>),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn list_purposes(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    Query(query): Query<PageQuery>,
) -> Result<Page<PurposeResponse>, Error> {
    let page = service.list_purposes(&tenant, &PageRequest::try_from(query)?).await?;
    Ok(page.map(PurposeResponse::from))
}

/// The notice of a purpose, to read before consenting.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicNoticeResponse {
    /// Key of the purpose.
    #[schema(example = "marketing.email")]
    pub purpose: String,
    /// The version to name when consenting (`notice_version`).
    pub version: i32,
    /// The text to show: the data processed, the purpose, who controls the data, the person's rights.
    pub text: String,
    /// Sensitive personal data is processed.
    pub sensitive: bool,
    /// What the processing rests on. Ask for consent only when it is `consent`; otherwise show the notice for
    /// information (consent is refused with `409 privacy.consent_not_basis`).
    #[schema(example = "consent")]
    pub legal_basis: String,
}

/// Read the notice of a purpose without signing in.
///
/// What a person reads before consenting, including people without an account (a form, a link in a mail): the text,
/// its version (to send with the consent), whether sensitive data is processed, and the legal basis (ask for consent
/// only under `consent`). Nothing else about the purpose.
#[endpoint(
    get,
    path = "/notices/{key}",
    public,
    params(("key" = String, Path, description = "Key of the purpose.")),
    responses(
        (status = 200, description = "The notice in use.", body = Data<PublicNoticeResponse>),
        (status = 404, description = "No purpose with this key, it is turned off, or its notice cannot take consent yet (published by a merged tenant, or the key changed since); code `privacy.purpose_not_found`.", body = Problem),
    )
)]
pub(super) async fn get_public_notice(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    Path(key): Path<String>,
) -> Result<Data<PublicNoticeResponse>, Error> {
    let notice = service.notice_in_use(&tenant, &key).await?;
    Ok(Data {
        data: PublicNoticeResponse {
            purpose: key,
            version: notice.version,
            text: notice.text,
            sensitive: notice.sensitive,
            legal_basis: notice.legal_basis,
        },
    })
}

/// Declare a processing purpose.
///
/// Requires `privacy.purposes.manage` for the whole tenant (a grant at the root unit). The notice becomes version 1. An AI
/// agent's call waits for a person's approval (202): a purpose not resting on consent lets processing go on for
/// everyone.
#[endpoint(
    post,
    path = "/purposes",
    permission = "privacy.purposes.manage",
    approval = "agent",
    request_body = PurposeRequest,
    responses(
        (status = 201, description = "Created.", body = Data<PurposeResponse>),
        (status = 403, description = "Missing permission `privacy.purposes.manage` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 409, description = "A purpose has this key; code `privacy.purpose_key_taken`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn create_purpose(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<PurposeRequest>,
) -> Result<Created<PurposeResponse>, Error> {
    principal.require(&PURPOSES_MANAGE)?;
    let purpose = NewPurpose {
        key: input.key,
        name: input.name,
        description: input.description,
        notice: NewNotice {
            text: input.notice,
            data_kinds: input.data_kinds,
            sensitive: input.sensitive,
            reconsent: None,
            legal_basis: input.legal_basis,
            basis_detail: input.basis_detail,
        },
    };
    let created = service.create_purpose(&tenant, &principal, purpose).await?;
    let location = format!("/privacy/purposes/{}", created.0.id);
    Ok(Created::new(location, created.into()))
}

/// Get a purpose and its notice in use.
///
/// Any signed-in user.
#[endpoint(
    get,
    path = "/purposes/{id}",
    signed_in,
    params(("id" = Uuid, Path, description = "Id of the purpose.")),
    responses(
        (status = 200, description = "The purpose.", body = Data<PurposeResponse>, etag),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 404, description = "No purpose with this id; code `privacy.purpose_not_found`.", body = Problem),
    )
)]
pub(super) async fn get_purpose(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    Path(id): Path<Uuid>,
) -> Result<Tagged<PurposeResponse>, Error> {
    let purpose = service.get_purpose(&tenant, id).await?;
    Ok(Tagged { version: purpose.0.updated_at, data: purpose.into() })
}

/// Rename, re-key, describe, or turn a purpose on or off.
///
/// Requires `privacy.purposes.manage` for the whole tenant. A purpose turned off takes no new consent; withdrawing
/// still works.
#[endpoint(
    patch,
    path = "/purposes/{id}",
    permission = "privacy.purposes.manage",
    params(("id" = Uuid, Path, description = "Id of the purpose."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the record since; otherwise `412`.")),
    request_body = UpdatePurposeRequest,
    responses(
        (status = 200, description = "The purpose after the change.", body = Data<PurposeResponse>, etag),
        (status = 403, description = "Missing permission `privacy.purposes.manage` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "No purpose with this id; code `privacy.purpose_not_found`.", body = Problem),
        (status = 409, description = "Another purpose has this key (`privacy.purpose_key_taken`), or the purpose is on while its key changes (`privacy.purpose_active`).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it. Get it again and retry; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn update_purpose(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdatePurposeRequest>,
) -> Result<Tagged<PurposeResponse>, Error> {
    principal.require(&PURPOSES_MANAGE)?;
    let expected = if_match.expected()?;
    let changes = PurposeChanges {
        key: input.key,
        name: input.name,
        description: input.description,
        active: input.active,
    };
    let purpose = service.update_purpose(&tenant, &principal, id, changes, expected).await?;
    Ok(Tagged { version: purpose.0.updated_at, data: purpose.into() })
}

/// Publish a new version of the notice of a purpose.
///
/// Requires `privacy.purposes.manage` for the whole tenant; an AI agent's call waits for a person's approval (202): a
/// change of `legal_basis` decides whether everyone's data may be processed. New consents must be given to the new
/// version. Unless
/// `reconsent` is `false`, consents to earlier versions stop counting (`has_consent` is `false`, `effective: false`)
/// until the person consents again.
#[endpoint(
    post,
    path = "/purposes/{id}/notices",
    permission = "privacy.purposes.manage",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the purpose."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the record since; otherwise `412`.")),
    request_body = NoticeRequest,
    responses(
        (status = 201, description = "Published; the purpose with its new notice.", body = Data<PurposeResponse>),
        (status = 403, description = "Missing permission `privacy.purposes.manage` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "No purpose with this id; code `privacy.purpose_not_found`.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it. Get it again and retry; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid, or `reconsent: false` for a change that requires consent again; see `errors`.", body = Problem),
    )
)]
pub(super) async fn publish_purpose_notice(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<NoticeRequest>,
) -> Result<Created<PurposeResponse>, Error> {
    principal.require(&PURPOSES_MANAGE)?;
    let expected = if_match.expected()?;
    let notice = NewNotice {
        text: input.text,
        data_kinds: input.data_kinds,
        sensitive: input.sensitive,
        reconsent: input.reconsent,
        legal_basis: input.legal_basis,
        basis_detail: input.basis_detail,
    };
    let purpose = service.publish_notice(&tenant, &principal, id, notice, expected).await?;
    let version = purpose.0.version;
    Ok(Created::new(format!("/privacy/purposes/{id}/notices/{version}"), purpose.into()))
}

/// List every version of the notice of a purpose.
///
/// What each version said, as proof of what a person consented to. Any signed-in user. Newest first unless
/// `order=asc`.
#[endpoint(
    get,
    path = "/purposes/{id}/notices",
    signed_in,
    params(("id" = Uuid, Path, description = "Id of the purpose."), PageQuery),
    responses(
        (status = 200, description = "One page of notice versions.", body = Page<NoticeResponse>),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 404, description = "No purpose with this id; code `privacy.purpose_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn list_purpose_notices(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    Path(id): Path<Uuid>,
    Query(query): Query<PageQuery>,
) -> Result<Page<NoticeResponse>, Error> {
    let page = service.list_notices(&tenant, id, &PageRequest::try_from(query)?).await?;
    Ok(page.map(NoticeResponse::from))
}

/// Get one version of the notice of a purpose.
///
/// What that version said, as proof of what a person consented to. Any signed-in user.
#[endpoint(
    get,
    path = "/purposes/{id}/notices/{version}",
    signed_in,
    params(
        ("id" = Uuid, Path, description = "Id of the purpose."),
        ("version" = i32, Path, description = "Version of the notice, from 1."),
    ),
    responses(
        (status = 200, description = "The notice version.", body = Data<NoticeResponse>),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 404, description = "No purpose with this id (`privacy.purpose_not_found`), or no such version (`privacy.notice_not_found`).", body = Problem),
    )
)]
pub(super) async fn get_purpose_notice(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    Path((id, version)): Path<(Uuid, i32)>,
) -> Result<Data<NoticeResponse>, Error> {
    let notice = service.get_notice(&tenant, id, version).await?;
    Ok(Data { data: notice.into() })
}

/// List your answers to each purpose.
///
/// One item per purpose you answered: your latest answer and whether it counts now (`effective`); a consent to a
/// notice replaced by a change that requires consent again shows `reconsent_required`. Any signed-in user, for
/// themselves.
#[endpoint(
    get,
    path = "/me/consents",
    signed_in,
    params(PageQuery),
    responses(
        (status = 200, description = "One page of your consents.", body = Page<ConsentStateResponse>),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn list_my_consents(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<PageQuery>,
) -> Result<Page<ConsentStateResponse>, Error> {
    let request = PageRequest::try_from(query)?;
    let page = service.list_consents(&tenant, &principal, principal.user_id(), &request).await?;
    Ok(page.map(ConsentStateResponse::from))
}

/// List the history of your consents and withdrawals.
///
/// Every answer you gave, with the notice version and channel; entries never change. Newest first unless
/// `order=asc`.
#[endpoint(
    get,
    path = "/me/consents/history",
    signed_in,
    params(PageQuery),
    responses(
        (status = 200, description = "One page of your consent history.", body = Page<ConsentRecordResponse>),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn list_my_consent_history(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<PageQuery>,
) -> Result<Page<ConsentRecordResponse>, Error> {
    let request = PageRequest::try_from(query)?;
    let page = service.consent_history(&tenant, &principal, principal.user_id(), &request).await?;
    Ok(page.map(ConsentRecordResponse::for_subject))
}

/// Give or withdraw your consent to a purpose.
///
/// `granted: true` consents to the notice version you read, which must be the one in use; `granted: false`
/// refuses or withdraws (always allowed, also for a purpose turned off). Withdrawing does not undo processing done
/// before. Withdrawing also works while the tenant is read-only. Any signed-in user, for themselves. An AI agent's
/// consent waits for its owner's approval (202); a withdrawal never waits.
#[endpoint(
    put,
    path = "/me/consents/{purpose_id}",
    signed_in,
    approval = "agent",
    approval_unless(granted = false),
    params(("purpose_id" = Uuid, Path, description = "Id of the purpose.")),
    request_body = ConsentRequest,
    responses(
        (status = 200, description = "Your consent to the purpose now.", body = Data<ConsentStateResponse>),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 403, description = "The caller is a service account, which has no personal data of its own; code `privacy.not_a_person`. Or consent was given while the tenant is read-only; code `tenant_read_only`.", body = Problem),
        (status = 404, description = "No purpose with this id; code `privacy.purpose_not_found`.", body = Problem),
        (status = 409, description = "The notice changed since you read it (`privacy.notice_outdated`: read the new version), the purpose is turned off (`privacy.purpose_inactive`), its notice comes from a merged tenant (`privacy.notice_of_other_controller`), or its key changed since the notice was published (`privacy.notice_required`). For an approved AI agent: the person withdrew or objected after the agent asked (`privacy.refused_since_asked`), a request of theirs to restrict or object still holds (`privacy.restriction_in_force`), or the approval cannot be used (`kernel.approval_invalid`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn set_my_consent(
    State(answers): State<Answers>,
    tenant: TenantContext,
    principal: Principal,
    Path(purpose_id): Path<Uuid>,
    ValidJson(input): ValidJson<ConsentRequest>,
) -> Result<Data<ConsentStateResponse>, Error> {
    answers.allow(&tenant, input.granted).await?;
    let state = answers
        .service
        .record_own_consent(&tenant, &principal, input.input(purpose_id, "api"))
        .await?;
    Ok(Data { data: state.into() })
}

/// List a person's answers to each purpose.
///
/// Requires `privacy.consents.read` for the whole tenant.
#[endpoint(
    get,
    path = "/users/{user_id}/consents",
    permission = "privacy.consents.read",
    params(("user_id" = Uuid, Path, description = "Id of the person."), PageQuery),
    responses(
        (status = 200, description = "One page of the person's consents.", body = Page<ConsentStateResponse>),
        (status = 403, description = "Missing permission `privacy.consents.read` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn list_user_consents(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(user_id): Path<Uuid>,
    Query(query): Query<PageQuery>,
) -> Result<Page<ConsentStateResponse>, Error> {
    principal.require(&CONSENTS_READ)?;
    let request = PageRequest::try_from(query)?;
    let page = service.list_consents(&tenant, &principal, user_id, &request).await?;
    Ok(page.map(ConsentStateResponse::from))
}

/// List the history of a person's consents and withdrawals.
///
/// Requires `privacy.consents.read` for the whole tenant. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/users/{user_id}/consents/history",
    permission = "privacy.consents.read",
    params(("user_id" = Uuid, Path, description = "Id of the person."), PageQuery),
    responses(
        (status = 200, description = "One page of the person's consent history.", body = Page<ConsentRecordResponse>),
        (status = 403, description = "Missing permission `privacy.consents.read` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn list_user_consent_history(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(user_id): Path<Uuid>,
    Query(query): Query<PageQuery>,
) -> Result<Page<ConsentRecordResponse>, Error> {
    principal.require(&CONSENTS_READ)?;
    let request = PageRequest::try_from(query)?;
    let page = service.consent_history(&tenant, &principal, user_id, &request).await?;
    Ok(page.map(|record| ConsentRecordResponse::for_reader(&principal, record)))
}

/// Record a consent or withdrawal a person gave on another channel.
///
/// For answers given on paper, by phone, text message or email: `channel` is required, `evidence` recommended.
/// Recording a withdrawal also works while the tenant is read-only.
/// Requires `privacy.consents.record` for the whole tenant. An AI agent's consent waits for a person's approval (202),
/// and the entry names both (`agent`); a withdrawal never waits.
#[endpoint(
    put,
    path = "/users/{user_id}/consents/{purpose_id}",
    permission = "privacy.consents.record",
    approval = "agent",
    approval_unless(granted = false),
    params(("user_id" = Uuid, Path, description = "Id of the person."), ("purpose_id" = Uuid, Path, description = "Id of the purpose.")),
    request_body = ConsentRequest,
    responses(
        (status = 200, description = "The person's consent to the purpose now.", body = Data<ConsentStateResponse>),
        (status = 403, description = "Missing permission `privacy.consents.record` (`permission_denied`), or held only below the root unit (`org_out_of_scope`). Or consent was given while the tenant is read-only; code `tenant_read_only`.", body = Problem),
        (status = 404, description = "No purpose with this id (`privacy.purpose_not_found`), or nobody known with this `user_id`: no account or registered subject, and no module of the tenant holds data about them, or the account was deleted (`privacy.subject_not_found`).", body = Problem),
        (status = 409, description = "The notice changed (`privacy.notice_outdated`), the purpose is turned off (`privacy.purpose_inactive`), its notice comes from a merged tenant (`privacy.notice_of_other_controller`), or its key changed since the notice was published (`privacy.notice_required`). For an approved AI agent: the person withdrew or objected after the agent asked (`privacy.refused_since_asked`), a request of theirs to restrict or object still holds (`privacy.restriction_in_force`), or the approval cannot be used (`kernel.approval_invalid`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn record_user_consent(
    State(answers): State<Answers>,
    tenant: TenantContext,
    principal: Principal,
    Path((user_id, purpose_id)): Path<(Uuid, Uuid)>,
    ValidJson(input): ValidJson<ConsentRequest>,
) -> Result<Data<ConsentStateResponse>, Error> {
    // Đủ quyền ở nút gốc rồi mới xét khách chỉ đọc: người không đủ quyền không biết trạng thái của khách.
    principal.require_at_root(&CONSENTS_RECORD)?;
    answers.allow(&tenant, input.granted).await?;
    let input = input.input(purpose_id, "");
    let state = answers.service.record_consent_for(&tenant, &principal, user_id, input).await?;
    Ok(Data { data: state.into() })
}
