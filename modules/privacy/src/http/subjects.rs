//! Chủ thể dữ liệu không có tài khoản (tra / đăng ký theo email, số điện thoại, bản ghi người của module khác), ngày
//! sinh (trẻ em), đồng ý của họ hay của cha mẹ / người giám hộ, xuất / xoá, và link rút đồng ý không cần đăng nhập.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{ConsentRecordResponse, ConsentStateResponse};
use crate::consent::{ConsentInput, Party};
use crate::entity::Subject;
use crate::permissions::{CONSENTS_READ, CONSENTS_RECORD, REQUESTS_EXPORT, REQUESTS_MANAGE};
use crate::service::PrivacyService;

/// A data subject to find, or register the first time.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResolveSubjectRequest {
    /// `email`, `phone` (international format, `+84…`), `contact` (id of a person record of another module) or
    /// `user` (a user id: to record the birth date of a user who may be a child).
    #[schema(example = "email")]
    pub kind: String,
    /// The email address (compared trimmed and lowercased), phone number or id. Kept only as a keyed hash.
    #[schema(example = "guest@example.com")]
    pub value: String,
}

/// A data subject known to the module. Never carries the email address or phone number: the module keeps only a keyed
/// hash of them.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SubjectResponse {
    /// Id of the subject: the user id for kind `user`.
    pub id: Uuid,
    /// `user`, `email`, `phone` or `contact`.
    pub kind: String,
    /// The person record of another module, for kind `contact`.
    pub contact_id: Option<Uuid>,
    /// `YYYY-MM-DD`, when recorded: a child (by age) needs a parent's or guardian's consent.
    #[schema(example = "2015-04-30")]
    pub birth_date: Option<String>,
    /// Why this adult has a legal representative (e.g. the number of a court decision), when recorded: only the
    /// representative's consent then counts, and they make requests on the person's behalf.
    pub representative_basis: Option<String>,
    /// Whose consent counts for this person now: `subject`, `guardian` (a parent, guardian or legal representative) or
    /// `guardian_and_subject` (see `GET /api/v1/privacy/rules`, `children`).
    #[schema(example = "subject")]
    pub requires: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl SubjectResponse {
    pub(crate) fn of(service: &PrivacyService, subject: Subject) -> Self {
        let requires = service.requires(Some(&subject)).as_str().to_owned();
        SubjectResponse {
            id: subject.subject_id,
            kind: subject.kind,
            contact_id: subject.contact_id,
            birth_date: subject.birth_date.map(|date| date.to_string()),
            representative_basis: subject.representative_basis,
            requires,
            created_at: subject.created_at,
            updated_at: subject.updated_at,
        }
    }
}

/// The birth date of a data subject.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BirthDateRequest {
    /// `YYYY-MM-DD`, not in the future nor before 1900; `null` clears it (the person then counts as an adult).
    #[schema(example = "2015-04-30")]
    pub birth_date: Option<String>,
}

/// Why an adult has a legal representative.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RepresentativeRequest {
    /// The ground, 1 to 500 characters: the number and date of the court decision declaring the person without, or
    /// with limited, legal capacity, or with difficulty understanding or controlling their acts. Write only the
    /// reference, never a diagnosis (it is returned with the subject). `null` clears it.
    #[schema(example = "Decision 15/2026/QD-TA of the People's Court of District 1, 2026-03-02")]
    pub basis: Option<String>,
}

/// A parent or guardian answering on behalf of a child.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GuardianInput {
    /// `parent`, `guardian` or `court_appointed` (a representative appointed by a court).
    #[schema(example = "parent")]
    pub relation: String,
    /// Name of the person answering, 1 to 200 characters.
    pub name: String,
}

impl From<GuardianInput> for crate::api::Guardian {
    fn from(input: GuardianInput) -> Self {
        crate::api::Guardian::new(input.relation, input.name)
    }
}

/// A consent or withdrawal of a data subject, recorded by staff.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SubjectConsentRequest {
    /// `true`: consent; `false`: refuse or withdraw (by anyone: ends the person's and the guardian's consent).
    pub granted: bool,
    /// The notice version the person read; a consent must name the version in use (`privacy.notice_outdated`).
    pub notice_version: i32,
    /// `paper`, `call`, `sms`, `email` or `other`.
    pub channel: String,
    /// Proof of the answer (a document number, a call recording id), up to 500 characters. Required when a parent or
    /// guardian consents.
    pub evidence: Option<String>,
    /// A parent or guardian answering on behalf of a child; omitted: the person themselves.
    pub guardian: Option<GuardianInput>,
}

impl SubjectConsentRequest {
    pub(crate) fn input(self, purpose_id: Uuid) -> ConsentInput {
        ConsentInput {
            purpose_id,
            granted: self.granted,
            notice_version: self.notice_version,
            channel: self.channel,
            evidence: self.evidence,
            party: self
                .guardian
                .map_or(Party::Subject, |guardian| Party::Guardian(guardian.into())),
        }
    }
}

/// What the module keeps about a data subject without an account (never an email or phone number).
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SubjectExport {
    pub subject: SubjectResponse,
    /// Every consent and withdrawal, oldest first.
    pub consents: Vec<ConsentRecordResponse>,
}

impl SubjectExport {
    pub(crate) fn of(
        service: &PrivacyService,
        (subject, consents): (Subject, Vec<crate::entity::Consent>),
    ) -> Self {
        SubjectExport {
            subject: SubjectResponse::of(service, subject),
            consents: consents.into_iter().map(ConsentRecordResponse::from).collect(),
        }
    }
}

/// Which purpose a withdrawal link is for.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct WithdrawalTokenQuery {
    /// Id of the purpose.
    pub purpose_id: Uuid,
}

/// The token of a withdrawal link.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct WithdrawalTokenResponse {
    /// Put it in a link of the mails sent to the person; the page behind the link sends it to
    /// `POST /api/v1/privacy/withdrawals`. Always the same for the same subject and purpose; it never expires and can
    /// only withdraw.
    pub token: String,
}

/// A withdrawal through a link.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WithdrawalRequest {
    /// The token from the link.
    #[schema(write_only)]
    pub token: String,
}

/// What was withdrawn.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct WithdrawalResponse {
    pub purpose_id: Uuid,
    pub purpose_key: String,
    /// Name of the purpose, to show the person what they withdrew from.
    pub purpose_name: String,
    /// Always `false`: the consent is withdrawn.
    pub granted: bool,
    pub withdrawn_at: Timestamp,
}

/// Find or register a data subject without an account.
///
/// Returns the subject with this email address, phone number, contact id or user id, registering it the first time
/// (the same id every time after). The email or phone number is kept only as a keyed hash and never returned. Requires
/// `privacy.consents.record` for the whole tenant.
#[endpoint(
    post,
    path = "/subjects/resolve",
    permission = "privacy.consents.record",
    request_body = ResolveSubjectRequest,
    responses(
        (status = 200, description = "The subject.", body = Data<SubjectResponse>),
        (status = 403, description = "Missing permission `privacy.consents.record` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 409, description = "A user id equal to the id of another subject of the tenant; code `privacy.subject_id_taken`.", body = Problem),
        (status = 422, description = "`kind` is unknown or `value` is not a valid email, phone number in international format or id; see `errors`.", body = Problem),
    )
)]
pub(super) async fn resolve_subject(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<ResolveSubjectRequest>,
) -> Result<Data<SubjectResponse>, Error> {
    principal.require(&CONSENTS_RECORD)?;
    let subject = service.resolve_subject(&tenant, &principal, &input.kind, &input.value).await?;
    Ok(Data { data: SubjectResponse::of(&service, subject) })
}

/// Get a data subject.
///
/// Requires `privacy.consents.read` for the whole tenant.
#[endpoint(
    get,
    path = "/subjects/{id}",
    permission = "privacy.consents.read",
    params(("id" = Uuid, Path, description = "Id of the subject.")),
    responses(
        (status = 200, description = "The subject.", body = Data<SubjectResponse>),
        (status = 403, description = "Missing permission `privacy.consents.read` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "No subject with this id; code `privacy.subject_not_found`.", body = Problem),
    )
)]
pub(super) async fn get_subject(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<SubjectResponse>, Error> {
    principal.require(&CONSENTS_READ)?;
    let subject = service.get_subject(&tenant, &principal, id).await?;
    Ok(Data { data: SubjectResponse::of(&service, subject) })
}

/// Record or clear the birth date of a data subject.
///
/// From then on a child (by age, with the thresholds in force) needs the consent of a parent or guardian, and from the
/// age set by law their own too; consents already given count again only once every consent required is given.
/// Requires `privacy.consents.record` for the whole tenant.
#[endpoint(
    put,
    path = "/subjects/{id}/birth-date",
    permission = "privacy.consents.record",
    params(("id" = Uuid, Path, description = "Id of the subject.")),
    request_body = BirthDateRequest,
    responses(
        (status = 200, description = "The subject.", body = Data<SubjectResponse>),
        (status = 403, description = "Missing permission `privacy.consents.record` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "No subject with this id; code `privacy.subject_not_found`.", body = Problem),
        (status = 422, description = "The date is invalid, in the future or before 1900; see `errors`.", body = Problem),
    )
)]
pub(super) async fn set_subject_birth_date(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<BirthDateRequest>,
) -> Result<Data<SubjectResponse>, Error> {
    principal.require(&CONSENTS_RECORD)?;
    let subject = service.set_birth_date(&tenant, &principal, id, input.birth_date).await?;
    Ok(Data { data: SubjectResponse::of(&service, subject) })
}

/// Your own birth date.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct OwnBirthDateRequest {
    /// `YYYY-MM-DD`; not in the future, not before 1900.
    #[schema(example = "2010-04-30")]
    pub birth_date: String,
}

/// Give your own birth date.
///
/// For an app that asks your age (for example at sign-up): from then on, while you are a child, your consent counts
/// only with a parent's or guardian's. Given once: giving the same date again changes nothing; a different one is
/// refused, and the staff handling personal data correct it. Any signed-in user, for themselves.
#[endpoint(
    put,
    path = "/me/birth-date",
    signed_in,
    request_body = OwnBirthDateRequest,
    responses(
        (status = 200, description = "You as a data subject, with whose consent counts now (`requires`).", body = Data<SubjectResponse>),
        (status = 401, description = "Not signed in.", body = Problem),
        (status = 403, description = "A service account has no birth date; code `privacy.not_a_person`.", body = Problem),
        (status = 404, description = "You were erased as a data subject; code `privacy.subject_not_found`.", body = Problem),
        (status = 409, description = "Another birth date is already recorded; code `privacy.birth_date_recorded`.", body = Problem),
        (status = 422, description = "The date is invalid, in the future or before 1900; see `errors`.", body = Problem),
    )
)]
pub(super) async fn set_own_birth_date(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<OwnBirthDateRequest>,
) -> Result<Data<SubjectResponse>, Error> {
    let subject = service.set_own_birth_date(&tenant, &principal, &input.birth_date).await?;
    Ok(Data { data: SubjectResponse::of(&service, subject) })
}

/// Record or clear that an adult data subject has a legal representative.
///
/// For a person who lacks, or has limited, legal capacity, or has difficulty understanding or controlling their acts.
/// While recorded, only the consent of the representative (`guardian`, any relation) counts, and requests are made by
/// the representative, as for a young child; cleared, the person's own consent counts
/// again. Each change withdraws every answer held (channel `voided`): ask the party now required again. For a user,
/// register the subject first (`POST /api/v1/privacy/subjects/resolve`, kind `user`). Requires
/// `privacy.consents.record` for the whole tenant.
#[endpoint(
    put,
    path = "/subjects/{id}/representative",
    permission = "privacy.consents.record",
    params(("id" = Uuid, Path, description = "Id of the subject.")),
    request_body = RepresentativeRequest,
    responses(
        (status = 200, description = "The subject.", body = Data<SubjectResponse>),
        (status = 403, description = "Missing permission `privacy.consents.record` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "No subject with this id (a user not yet resolved, `POST /subjects/resolve`); code `privacy.subject_not_found`.", body = Problem),
        (status = 422, description = "`basis` is empty or longer than 500 characters; see `errors`.", body = Problem),
    )
)]
pub(super) async fn set_subject_representative(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<RepresentativeRequest>,
) -> Result<Data<SubjectResponse>, Error> {
    principal.require(&CONSENTS_RECORD)?;
    let subject = service.set_representative(&tenant, &principal, id, input.basis).await?;
    Ok(Data { data: SubjectResponse::of(&service, subject) })
}

/// List a data subject's answers to each purpose.
///
/// Whether each counts now (`effective`) and whose consent is required (`requires`). Requires
/// `privacy.consents.read` for the whole tenant.
#[endpoint(
    get,
    path = "/subjects/{id}/consents",
    permission = "privacy.consents.read",
    params(("id" = Uuid, Path, description = "Id of the subject."), PageQuery),
    responses(
        (status = 200, description = "One page of the subject's consents.", body = Page<ConsentStateResponse>),
        (status = 403, description = "Missing permission `privacy.consents.read` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn list_subject_consents(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<PageQuery>,
) -> Result<Page<ConsentStateResponse>, Error> {
    principal.require(&CONSENTS_READ)?;
    let request = PageRequest::try_from(query)?;
    let page = service.list_consents(&tenant, &principal, id, &request).await?;
    Ok(page.map(ConsentStateResponse::from))
}

/// List the history of a data subject's consents and withdrawals.
///
/// Including those given by a parent or guardian. Requires `privacy.consents.read` for the whole tenant. Newest first
/// unless `order=asc`.
#[endpoint(
    get,
    path = "/subjects/{id}/consents/history",
    permission = "privacy.consents.read",
    params(("id" = Uuid, Path, description = "Id of the subject."), PageQuery),
    responses(
        (status = 200, description = "One page of the subject's consent history.", body = Page<ConsentRecordResponse>),
        (status = 403, description = "Missing permission `privacy.consents.read` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn list_subject_consent_history(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<PageQuery>,
) -> Result<Page<ConsentRecordResponse>, Error> {
    principal.require(&CONSENTS_READ)?;
    let request = PageRequest::try_from(query)?;
    let page = service.consent_history(&tenant, &principal, id, &request).await?;
    Ok(page.map(ConsentRecordResponse::from))
}

/// Record a consent or withdrawal of a data subject, or of a child's parent or guardian.
///
/// For answers given on paper, by phone, text message or email. With `guardian`, a parent or guardian answers for a
/// child. A withdrawal by anyone ends both the person's and the guardian's consent, and can be recorded while the tenant
/// is read-only. Requires `privacy.consents.record`
/// for the whole tenant.
#[endpoint(
    put,
    path = "/subjects/{id}/consents/{purpose_id}",
    permission = "privacy.consents.record",
    params(("id" = Uuid, Path, description = "Id of the subject."), ("purpose_id" = Uuid, Path, description = "Id of the purpose.")),
    request_body = SubjectConsentRequest,
    responses(
        (status = 200, description = "The subject's consent to the purpose now.", body = Data<ConsentStateResponse>),
        (status = 403, description = "Missing permission `privacy.consents.record` (`permission_denied`), or held only below the root unit (`org_out_of_scope`). Or consent was given while the tenant is read-only; code `tenant_read_only`.", body = Problem),
        (status = 404, description = "No purpose with this id (`privacy.purpose_not_found`), or no subject with this id — never registered or erased (`privacy.subject_not_found`).", body = Problem),
        (status = 409, description = "The notice changed (`privacy.notice_outdated`), the purpose is turned off (`privacy.purpose_inactive`), its notice comes from a merged tenant (`privacy.notice_of_other_controller`), its key changed since the notice was published (`privacy.notice_required`), or a guardian consents for a person who is neither a child by the birth date recorded nor has a legal representative recorded (`privacy.not_a_child`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
pub(super) async fn record_subject_consent(
    State(answers): State<super::consent::Answers>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, purpose_id)): Path<(Uuid, Uuid)>,
    ValidJson(input): ValidJson<SubjectConsentRequest>,
) -> Result<Data<ConsentStateResponse>, Error> {
    // Đủ quyền ở nút gốc rồi mới xét khách chỉ đọc: người không đủ quyền không biết trạng thái của khách.
    principal.require_at_root(&CONSENTS_RECORD)?;
    answers.allow(&tenant, input.granted).await?;
    let state = answers
        .service
        .record_subject_consent_for(&tenant, &principal, id, input.input(purpose_id))
        .await?;
    Ok(Data { data: state.into() })
}

/// Get the token of a link that withdraws a data subject's consent.
///
/// Put it in the mails sent to the person, so they can withdraw without an account
/// (`POST /api/v1/privacy/withdrawals`). Requires `privacy.consents.record` for the whole tenant.
#[endpoint(
    get,
    path = "/subjects/{id}/withdrawal-token",
    permission = "privacy.consents.record",
    params(("id" = Uuid, Path, description = "Id of the subject or user."), WithdrawalTokenQuery),
    responses(
        (status = 200, description = "The token.", body = Data<WithdrawalTokenResponse>),
        (status = 403, description = "Missing permission `privacy.consents.record` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "No purpose with this id; code `privacy.purpose_not_found`.", body = Problem),
        (status = 422, description = "`purpose_id` is missing or not an id.", body = Problem),
    )
)]
pub(super) async fn get_subject_withdrawal_token(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<WithdrawalTokenQuery>,
) -> Result<Data<WithdrawalTokenResponse>, Error> {
    principal.require(&CONSENTS_RECORD)?;
    let token = service.withdrawal_token_for(&tenant, &principal, id, query.purpose_id).await?;
    Ok(Data { data: WithdrawalTokenResponse { token } })
}

/// Export what the module keeps about a data subject without an account.
///
/// Their kind, birth date and consent history (never an email or phone number: the module keeps only a keyed hash).
/// For a user, export through the account instead. Requires `privacy.requests.export` for the whole tenant.
#[endpoint(
    get,
    path = "/subjects/{id}/export",
    permission = "privacy.requests.export",
    params(("id" = Uuid, Path, description = "Id of the subject.")),
    responses(
        (status = 200, description = "The subject's data.", body = Data<SubjectExport>),
        (status = 403, description = "Missing permission `privacy.requests.export` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "No subject with this id; code `privacy.subject_not_found`.", body = Problem),
        (status = 409, description = "The subject is a user account; code `privacy.subject_is_user`.", body = Problem),
    )
)]
pub(super) async fn export_subject(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<SubjectExport>, Error> {
    principal.require(&REQUESTS_EXPORT)?;
    let exported = service.export_subject(&tenant, &principal, id).await?;
    Ok(Data { data: SubjectExport::of(&service, exported) })
}

/// Erase a data subject without an account.
///
/// Their identifier (the email or phone number no longer finds them), birth date and current consents are removed;
/// the consent history stays under the bare id as proof. Event `privacy.subject_erased` tells other modules. For a
/// user, delete the account instead. Requires `privacy.requests.manage` for the whole tenant. An AI agent's call waits
/// for a person's approval (202).
#[endpoint(
    delete,
    path = "/subjects/{id}",
    permission = "privacy.requests.manage",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the subject.")),
    responses(
        (status = 204, description = "Erased."),
        (status = 403, description = "Missing permission `privacy.requests.manage` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "No subject with this id; code `privacy.subject_not_found`.", body = Problem),
        (status = 409, description = "The subject is a user account; code `privacy.subject_is_user`.", body = Problem),
    )
)]
pub(super) async fn erase_subject(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    principal.require(&REQUESTS_MANAGE)?;
    service.erase_subject(&tenant, &principal, id).await?;
    Ok(NoContent)
}

/// Withdraw a consent through the link of a mail.
///
/// Needs no sign-in: the token of the link names the person and the purpose, and can only withdraw. Ends the
/// person's and their guardian's consent to that purpose. When nothing is left to withdraw (already withdrawn, or the
/// subject was erased) nothing is recorded: calling it again is harmless.
#[endpoint(
    post,
    path = "/withdrawals",
    public,
    request_body = WithdrawalRequest,
    responses(
        (status = 200, description = "Withdrawn.", body = Data<WithdrawalResponse>),
        (status = 400, description = "The token is not valid for this tenant; code `privacy.invalid_withdrawal_token`.", body = Problem),
        (status = 404, description = "The purpose no longer exists; code `privacy.purpose_not_found`.", body = Problem),
        (status = 422, description = "The body is missing `token`.", body = Problem),
    )
)]
pub(super) async fn withdraw_consent_by_link(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    ValidJson(input): ValidJson<WithdrawalRequest>,
) -> Result<Data<WithdrawalResponse>, Error> {
    let (purpose, withdrawn_at) = service.withdraw_by_token(&tenant, &input.token).await?;
    Ok(Data {
        data: WithdrawalResponse {
            purpose_id: purpose.id,
            purpose_key: purpose.key,
            purpose_name: purpose.name,
            granted: false,
            withdrawn_at,
        },
    })
}
