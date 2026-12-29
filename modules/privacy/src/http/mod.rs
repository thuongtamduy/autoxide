//! Endpoint REST của module `privacy`, dưới `/api/v1/privacy`. Handler chỉ: lấy dữ liệu vào → gọi service → trả
//! envelope. Kiểm permission ở nút gốc nằm trong service (REST và MCP như nhau); handler gọi `principal.require`
//! trước để báo `permission_denied` sớm.

mod breaches;
mod consent;
mod controller;
mod dossiers;
mod requests;
mod subject_data;
mod subject_requests;
mod subjects;

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::http::{Routes, Schema};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantDirectory;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::consent::CurrentConsent;
use crate::entity::{Breach, Consent, Notice, Purpose, Request};
use crate::permissions::{CONSENTS_READ, REQUESTS_READ};
use crate::purposes::notice_kinds;
use crate::service::{PrivacyService, split_kinds};

pub(crate) use breaches::BreachRequest;
pub(crate) use consent::ConsentRequest;
pub(crate) use controller::ControllerResponse;
pub(crate) use dossiers::{
    DossierExport, DossierRequest, DossierResponse, responses as dossier_responses,
};
pub(crate) use requests::SubjectDataResponse;
pub(crate) use subject_data::{SubjectDataRequest, SubjectExport};
pub(crate) use subject_requests::RequestTokenResponse;
pub(crate) use subjects::{GuardianInput, SubjectResponse, WithdrawalTokenResponse};

pub(crate) fn routes(service: Arc<PrivacyService>, tenants: TenantDirectory) -> Routes {
    // Quyền của chủ thể dữ liệu dùng được cả khi khách chỉ đọc (Luật 91/2025/QH15 Điều 4 khoản 1, 4): họ rút đồng ý, gửi
    // yêu cầu về dữ liệu của mình; nhân sự ghi thay (giấy, điện thoại), xử lý và đóng yêu cầu trong hạn luật, xoá dữ liệu.
    // Sổ sự cố cũng vậy: vi phạm dữ liệu phải báo cơ quan trong 72 giờ (Điều 23), không chờ khách được ghi lại.
    // Việc khác của module (khai mục đích, hồ sơ, gỡ hạn chế để xử lý tiếp) vẫn bị chặn.
    // Ba route trả lời đồng ý nhận cả "cho" lẫn "rút": phần CHO tự kiểm `ensure_writable`.
    let answers = routes![
        consent::set_my_consent,
        consent::record_user_consent,
        subjects::record_subject_consent
    ]
    .with_state(consent::Answers { service: service.clone(), tenants });
    let rights = routes![
        requests::submit_my_request,
        requests::record_privacy_request,
        requests::update_privacy_request,
        requests::extend_privacy_request,
        requests::close_privacy_request,
        requests::confirm_privacy_request_contact,
        requests::export_privacy_request_data,
        subjects::resolve_subject,
        subject_data::export_subject,
        subject_data::erase_subject,
        subjects::withdraw_consent_by_link,
        subject_requests::submit_subject_request,
        subject_requests::get_subject_request_status,
        subject_requests::request_subject_request_link,
        subject_requests::confirm_request_contact,
        breaches::record_breach,
        breaches::update_breach,
        breaches::record_breach_notification
    ]
    .with_state(service.clone())
    .merge(answers)
    .allowed_while_read_only();
    routes![
        consent::list_privacy_rules,
        consent::list_purposes,
        consent::create_purpose,
        consent::get_purpose,
        consent::update_purpose,
        consent::publish_purpose_notice,
        consent::list_purpose_notices,
        consent::get_purpose_notice,
        consent::get_public_notice,
        consent::list_my_consents,
        consent::list_my_consent_history,
        consent::list_user_consents,
        consent::list_user_consent_history,
        requests::list_my_requests,
        requests::get_my_request,
        requests::list_privacy_requests,
        requests::get_privacy_request,
        requests::lift_privacy_request,
        breaches::list_breaches,
        breaches::get_breach,
        dossiers::create_dossier,
        dossiers::list_dossiers,
        dossiers::get_dossier,
        dossiers::update_dossier,
        dossiers::finalize_dossier,
        dossiers::record_dossier_submission,
        dossiers::revise_dossier,
        dossiers::export_dossier,
        dossiers::delete_dossier,
        controller::get_controller,
        controller::set_controller,
        subjects::get_subject,
        subjects::set_subject_birth_date,
        subjects::set_subject_representative,
        subjects::list_subject_consents,
        subjects::list_subject_consent_history,
        subjects::get_subject_withdrawal_token,
        subjects::set_own_birth_date,
        subject_requests::get_subject_request_token
    ]
    .with_state(service)
    .merge(rights)
}

/// One version of the notice of a purpose: what the person reads before consenting.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct NoticeResponse {
    pub id: Uuid,
    pub purpose_id: Uuid,
    /// Starts at 1; each new text is a new version. A version never changes.
    pub version: i32,
    /// The text shown to the person: the data processed, the purpose, who controls the data, the person's rights.
    pub text: String,
    /// Kinds of personal data processed, e.g. `email`, `phone`.
    pub data_kinds: Vec<String>,
    /// Sensitive personal data is processed; the person must be told.
    pub sensitive: bool,
    /// This version changed what the person must know (data, purpose, controller or rights): consents to earlier
    /// versions stopped counting and must be asked again. `false` for version 1 and for wording fixes.
    pub reconsent: bool,
    /// What the processing rests on: `consent`, or a case where the law needs no consent (`legal_bases` in
    /// `GET /api/v1/privacy/rules`).
    #[schema(example = "consent")]
    pub legal_basis: String,
    /// For a basis other than `consent`: the agreement, the law or the reason.
    pub basis_detail: Option<String>,
    pub created_at: Timestamp,
}

impl From<Notice> for NoticeResponse {
    fn from(notice: Notice) -> Self {
        NoticeResponse {
            id: notice.id,
            purpose_id: notice.purpose_id,
            version: notice.version,
            data_kinds: notice_kinds(&notice),
            text: notice.text,
            sensitive: notice.sensitive,
            reconsent: notice.reconsent,
            legal_basis: notice.legal_basis,
            basis_detail: notice.basis_detail,
            created_at: notice.created_at,
        }
    }
}

/// A purpose personal data is processed for, with the notice in use.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PurposeResponse {
    pub id: Uuid,
    /// Stable key other modules ask consent by, unique in the tenant.
    #[schema(example = "marketing.email")]
    pub key: String,
    #[schema(example = "Promotional emails")]
    pub name: String,
    pub description: String,
    /// `false`: takes no new consent (withdrawing still works).
    pub active: bool,
    /// The notice in use was published by another tenant, and names it as the controller: publish your own notice version
    /// before asking for consent.
    pub inherited: bool,
    /// The notice in use; consent must be given to this version.
    pub notice: NoticeResponse,
    /// Lowest notice version a consent still counts for; consents to older versions must be asked again. Above
    /// `notice.version` after a key change: publish a new notice version before asking for consent.
    pub consent_from_version: i32,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Changes with every edit of the purpose or its notice (not the notice version): the `ETag` of the REST responses.
    /// Send it back as `version` of the MCP tools `update_purpose` and `publish_purpose_notice`.
    #[schema(example = "1796112000000000")]
    pub etag: String,
}

impl From<(Purpose, Notice)> for PurposeResponse {
    fn from((purpose, notice): (Purpose, Notice)) -> Self {
        PurposeResponse {
            id: purpose.id,
            key: purpose.key,
            name: purpose.name,
            description: purpose.description,
            active: purpose.active,
            inherited: purpose.controller_id != purpose.tenant_id.as_uuid(),
            notice: notice.into(),
            consent_from_version: purpose.consent_from_version,
            created_at: purpose.created_at,
            updated_at: purpose.updated_at,
            etag: autoxide_kernel::version::text(purpose.updated_at),
        }
    }
}

/// A person's latest answer to a purpose, and whether it counts now.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ConsentStateResponse {
    /// The data subject: a user id, or the id of a subject without an account.
    pub user_id: Uuid,
    pub purpose_id: Uuid,
    /// The latest answer: `true` consented, `false` refused or withdrew.
    pub granted: bool,
    /// The consent counts now, the same answer other modules get before processing data: the latest answer is a
    /// consent, given to version `consent_from_version` of the purpose or later, the purpose is on, and its notice in
    /// use was published by this tenant (not `inherited`).
    pub effective: bool,
    /// The latest answer is a consent that no longer counts while the purpose is on: ask again with the notice in
    /// use (if the purpose is `inherited` or `consent_from_version` is above its notice version, publish a new notice
    /// version first).
    pub reconsent_required: bool,
    /// The notice version of the latest answer.
    pub notice_version: i32,
    /// A parent or guardian consents on behalf of the person (a child). A withdrawal by anyone sets it and `granted`
    /// to `false`.
    pub guardian_granted: bool,
    /// The notice version the parent or guardian consented to.
    pub guardian_notice_version: Option<i32>,
    /// Whose consent counts for this person now, by the birth date recorded and the age thresholds in force
    /// (`GET /api/v1/privacy/rules`): `subject` (an adult, or no birth date recorded), `guardian` (a child under the
    /// age of their own consent), `guardian_and_subject` (an older child: both).
    #[schema(example = "subject")]
    pub requires: String,
    /// Where the latest answer was given: `web`, `app`, `api`, `paper`, `call`, `sms`, `email`, `other`, `request`;
    /// `voided`: the system withdrew a consent recorded before the account was locked out, as someone else may have
    /// given it, or when the person's legal representative was recorded, cleared or changed.
    pub channel: String,
    pub updated_at: Timestamp,
}

impl From<CurrentConsent> for ConsentStateResponse {
    fn from(current: CurrentConsent) -> Self {
        let state = current.state;
        ConsentStateResponse {
            user_id: state.user_id,
            purpose_id: state.purpose_id,
            granted: state.granted,
            effective: current.effective,
            reconsent_required: current.reconsent_required,
            notice_version: state.notice_version,
            guardian_granted: state.guardian_granted,
            guardian_notice_version: state.guardian_notice_version,
            requires: current.requires.as_str().to_owned(),
            channel: state.channel,
            updated_at: state.updated_at,
        }
    }
}

/// One entry of the consent history. Entries are never removed, nor changed while the person's data is kept: once it is
/// erased, `guardian_name` and `evidence` are cleared after the period of `consents` in `GET /api/v1/privacy/rules` (for a
/// withdrawal, at once).
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ConsentRecordResponse {
    pub id: Uuid,
    pub user_id: Uuid,
    pub purpose_id: Uuid,
    /// `true`: consent given; `false`: refused or withdrawn.
    pub granted: bool,
    pub notice_version: i32,
    /// Same values as the current consent's `channel`, and `link` (a withdrawal link from a mail).
    pub channel: String,
    /// Who answered: `subject` (the person), `guardian` (a parent or guardian for a child), `link` (a withdrawal
    /// link).
    pub party: String,
    /// For `party: guardian`: `parent`, `guardian` or `court_appointed`.
    pub guardian_relation: Option<String>,
    /// For `party: guardian`: who consented on behalf of the child.
    pub guardian_name: Option<String>,
    /// Who recorded it: the person, or a staff member on their behalf (`null` in what the person themselves reads).
    pub recorded_by: Option<Uuid>,
    /// Proof attached by staff (a document number, a call recording id). `null` for `party: guardian` in what the
    /// person themselves reads (their own history, their data export): it is about how someone else was identified.
    pub evidence: Option<String>,
    pub recorded_at: Timestamp,
    /// Set when an AI agent recorded it (`recorded_by` is then the owner of the agent's credential); `null` otherwise.
    pub agent: Option<ConsentAgentResponse>,
}

/// The AI agent that recorded a consent or withdrawal, and who approved it. In what the person themselves reads, the ids
/// are `null` unless the agent, or the approval, is their own.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ConsentAgentResponse {
    /// The agent's API key or OAuth grant; `null` for a call through MCP with a person's own session.
    pub credential_id: Option<Uuid>,
    /// The approval request (`GET /api/v1/kernel/approvals/{id}`); `null` when it ran without one, as a withdrawal does.
    pub approval_id: Option<Uuid>,
    /// The person who approved the consent.
    pub approved_by: Option<Uuid>,
}

impl ConsentRecordResponse {
    /// Bản cho chính chủ thể (`/me/consents/history`, bản xuất gửi cho họ): xem [`crate::consent::own_evidence`]; nhân sự
    /// nào ghi thay thì không nêu.
    pub(crate) fn for_subject(mut record: Consent) -> Self {
        record.evidence = crate::consent::own_evidence(&record).map(str::to_owned);
        let subject = record.user_id;
        // Agent nào, yêu cầu duyệt nào: chỉ nêu khi là của chính họ. Việc có agent ghi, có người duyệt thì vẫn thấy.
        let own = record.recorded_by == Some(subject);
        record.recorded_by = record.recorded_by.filter(|by| *by == subject);
        let mut response = ConsentRecordResponse::from(record);
        if let Some(agent) = &mut response.agent {
            agent.credential_id = agent.credential_id.filter(|_| own);
            agent.approval_id = agent.approval_id.filter(|_| own);
            agent.approved_by = agent.approved_by.filter(|by| *by == subject);
        }
        response
    }
}

impl ConsentRecordResponse {
    /// Bản cho người gọi `principal` của đường nhân sự.
    pub(crate) fn for_reader(principal: &Principal, record: Consent) -> Self {
        let subject = record.user_id;
        if crate::service::reads_as_subject(principal, subject, &CONSENTS_READ) {
            return Self::for_subject(record);
        }
        record.into()
    }
}

impl From<Consent> for ConsentRecordResponse {
    fn from(record: Consent) -> Self {
        let agent = record.by_agent.then_some(ConsentAgentResponse {
            credential_id: record.agent_credential_id,
            approval_id: record.approval_id,
            approved_by: record.approved_by,
        });
        ConsentRecordResponse {
            id: record.id,
            user_id: record.user_id,
            purpose_id: record.purpose_id,
            granted: record.granted,
            notice_version: record.notice_version,
            channel: record.channel,
            party: record.party,
            guardian_relation: record.guardian_relation,
            guardian_name: record.guardian_name,
            recorded_by: record.recorded_by,
            evidence: record.evidence,
            recorded_at: record.recorded_at,
            agent,
        }
    }
}

/// A data subject request and its legal deadlines.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct RequestResponse {
    pub id: Uuid,
    /// The data subject.
    pub user_id: Uuid,
    /// `access`, `provide`, `rectify`, `delete`, `restrict`, `object`, `withdraw_consent` or `protect`.
    #[schema(example = "delete")]
    pub kind: String,
    /// `received`, `in_progress`, `completed`, `rejected`, `cancelled` (the account was deleted first), or `lifted` (a
    /// completed `restrict` / `object` request was lifted later).
    pub status: String,
    pub details: String,
    pub purpose_id: Option<Uuid>,
    /// `self` when the subject sent it signed in, `link` when sent through a request link without an account;
    /// otherwise the channel staff received it on.
    pub channel: String,
    pub received_at: Timestamp,
    /// Deadline for the first answer to the subject.
    pub respond_by: Timestamp,
    /// Deadline to carry out the request, extension included.
    pub due_at: Timestamp,
    /// A processor or third party must act too (longer deadline).
    pub third_parties: bool,
    /// Days added by the one extension (0: none).
    pub extension_days: i32,
    pub extension_reason: Option<String>,
    pub responded_at: Option<Timestamp>,
    /// The staff member handling it. Like every other staff id here, always `null` on your own requests
    /// (`/api/v1/privacy/me/requests`).
    pub assignee_id: Option<Uuid>,
    pub resolution: Option<String>,
    pub closed_at: Option<Timestamp>,
    /// Proof kept when a `delete` request closed, or a `restrict` / `object` request of a deleted account; `null` otherwise. `{"account_deleted": {"event_id", "checked_at", "remaining"}}`: closed
    /// after the account was deleted (the `auth.user_deleted` event) and every module had handled it; `remaining`: how many entries
    /// each module still keeps. While the request waits for the modules it is open and has `event_id` only. `{"confirmed": {"by", "checked_at", "remaining"}}`: closed as
    /// `completed` by staff — who, when, and how many entries each module still held in the person's export then
    /// (`privacy` itself excluded; `remaining: null`: not checked, the subject has no account). `{"subject_erased": {"by", "modules"}}`: a subject without an account was erased —
    /// who, and the modules that erased what they held (`null`: left out with `skip_modules`).
    #[schema(value_type = Option<Object>)]
    pub evidence: Option<serde_json::Value>,
    /// Effective date of the deadline rules used (`GET /api/v1/privacy/rules`).
    pub rule_version: String,
    pub updated_at: Timestamp,
    /// When a completed `restrict` / `object` request was lifted (`POST /api/v1/privacy/requests/{id}/lift`).
    pub lifted_at: Option<Timestamp>,
    /// Who lifted it.
    pub lifted_by: Option<Uuid>,
    /// Why it was lifted.
    pub lift_reason: Option<String>,
    /// When the subject's account was deleted or the subject erased; such a request can no longer be lifted.
    pub subject_deleted_at: Option<Timestamp>,
    /// `parent`, `guardian` or `court_appointed` when a parent or guardian made the request for a child; `null`: the
    /// person themselves.
    pub guardian_relation: Option<String>,
    /// Name of the parent or guardian who made it.
    pub guardian_name: Option<String>,
    /// For a rejected request: the legal ground it was refused on (`legal_bases` whose `refuses` lists the kind, in
    /// `GET /api/v1/privacy/rules`).
    pub refusal_basis: Option<String>,
    /// The email address left to tell how the request stands; the address itself is never returned. `pending`: its
    /// owner has not confirmed it yet, so nothing but the confirmation mail goes there (staff who checked it is theirs
    /// can confirm it for them: `POST /api/v1/privacy/requests/{id}/contact/confirm`); `confirmed`: confirmed by its
    /// owner or by staff; `on_record`: the subject's own address on record, used without confirmation; `null`: none
    /// kept (none given, or removed a day after the request closed, when not confirmed in time, or with the subject).
    #[schema(example = "pending")]
    pub contact_status: Option<String>,
    /// For a `pending` address: when it is removed unless confirmed.
    pub contact_confirm_by: Option<Timestamp>,
    /// When the address was confirmed.
    pub contact_confirmed_at: Option<Timestamp>,
    /// The staff member who confirmed it for its owner; `null` when the owner confirmed it. Always `null` on your own
    /// requests (`/api/v1/privacy/me/requests`).
    pub contact_confirmed_by: Option<Uuid>,
    /// Why staff confirmed it for its owner. Always `null` on your own requests (`/api/v1/privacy/me/requests`).
    pub contact_confirm_reason: Option<String>,
    /// Version of the request (it changes with every edit): the `ETag` of the REST responses for staff. Send it back as
    /// `version` of the MCP tools that change the request.
    #[schema(example = "1796112000000000")]
    pub version: String,
}

impl RequestResponse {
    /// Bản cho chính chủ thể (`/me/requests`, tool `*_my_request*`): bỏ lý do nhân sự xác nhận thay địa chỉ (có thể nói về
    /// người giám hộ: giấy tờ, hoàn cảnh) và mọi ID nhân sự — chủ thể không cần.
    pub(crate) fn for_subject(request: Request) -> Self {
        let evidence = crate::requests::own_evidence(&request);
        RequestResponse {
            assignee_id: None,
            evidence,
            lifted_by: None,
            contact_confirmed_by: None,
            contact_confirm_reason: None,
            ..request.into()
        }
    }
}

impl RequestResponse {
    /// Bản cho người gọi `principal` của đường nhân sự.
    pub(crate) fn for_reader(principal: &Principal, request: Request) -> Self {
        let subject = request.user_id;
        if crate::service::reads_as_subject(principal, subject, &REQUESTS_READ) {
            return Self::for_subject(request);
        }
        request.into()
    }
}

impl From<Request> for RequestResponse {
    fn from(request: Request) -> Self {
        let contact_status = crate::request_contact::contact_status(&request).map(str::to_owned);
        RequestResponse {
            id: request.id,
            user_id: request.user_id,
            kind: request.kind,
            status: request.status,
            details: request.details,
            purpose_id: request.purpose_id,
            channel: request.channel,
            received_at: request.received_at,
            respond_by: request.respond_by,
            due_at: request.due_at,
            third_parties: request.third_parties,
            extension_days: request.extension_days,
            extension_reason: request.extension_reason,
            responded_at: request.responded_at,
            assignee_id: request.assignee_id,
            resolution: request.resolution,
            closed_at: request.closed_at,
            // Chuỗi JSON do module tự ghi; hỏng (không xảy ra) thì coi như không có.
            evidence: request.evidence.as_deref().and_then(|text| serde_json::from_str(text).ok()),
            rule_version: request.rule_version,
            updated_at: request.updated_at,
            version: autoxide_kernel::version::text(request.updated_at),
            lifted_at: request.lifted_at,
            lifted_by: request.lifted_by,
            lift_reason: request.lift_reason,
            contact_status,
            contact_confirm_by: request.contact_confirm_by,
            contact_confirmed_at: request.contact_confirmed_at,
            contact_confirmed_by: request.contact_confirmed_by,
            contact_confirm_reason: request.contact_confirm_reason,
            subject_deleted_at: request.subject_deleted_at,
            guardian_relation: request.guardian_relation,
            guardian_name: request.guardian_name,
            refusal_basis: request.refusal_basis,
        }
    }
}

/// A personal data breach and its notification deadlines.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct BreachResponse {
    pub id: Uuid,
    pub title: String,
    /// What happened: time, place, acts, organizations or people involved.
    pub description: String,
    /// `low`, `medium`, `high` or `critical`.
    pub severity: String,
    pub data_kinds: Vec<String>,
    pub sensitive: bool,
    /// Location or biometric data is involved: the subjects must be notified in time too.
    pub special_data: bool,
    pub subjects_affected: Option<i64>,
    pub records_affected: Option<i64>,
    pub occurred_at: Option<Timestamp>,
    pub detected_at: Timestamp,
    pub consequences: String,
    pub measures: String,
    /// Contact of the personal data protection staff.
    pub contact: String,
    /// `open`, `contained` or `closed`.
    pub status: String,
    /// Deadline to notify the personal data protection authority.
    pub authority_due_at: Timestamp,
    pub authority_notified_at: Option<Timestamp>,
    pub authority_reference: Option<String>,
    /// Deadline to notify the subjects, when the law requires it.
    pub subjects_due_at: Option<Timestamp>,
    pub subjects_notified_at: Option<Timestamp>,
    /// How the subjects were first notified: `individual` or `public`. After `public`, notify each person as soon as
    /// possible and record it (`method: individual`) before closing.
    pub subjects_notice_method: Option<String>,
    /// When the subjects were notified one by one: the first notice itself, or the follow-up of a public one.
    pub subjects_individually_notified_at: Option<Timestamp>,
    /// Effective date of the deadline rules used.
    pub rule_version: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub closed_at: Option<Timestamp>,
    /// Number or code of the report confirming the breach, drawn up by the controller.
    pub confirmation_reference: Option<String>,
    /// When that report was drawn up; required before closing.
    pub confirmed_at: Option<Timestamp>,
}

impl From<Breach> for BreachResponse {
    fn from(breach: Breach) -> Self {
        BreachResponse {
            id: breach.id,
            title: breach.title,
            description: breach.description,
            severity: breach.severity,
            data_kinds: split_kinds(&breach.data_kinds),
            sensitive: breach.sensitive,
            special_data: breach.special_data,
            subjects_affected: breach.subjects_affected,
            records_affected: breach.records_affected,
            occurred_at: breach.occurred_at,
            detected_at: breach.detected_at,
            consequences: breach.consequences,
            measures: breach.measures,
            contact: breach.contact,
            status: breach.status,
            authority_due_at: breach.authority_due_at,
            authority_notified_at: breach.authority_notified_at,
            authority_reference: breach.authority_reference,
            subjects_due_at: breach.subjects_due_at,
            subjects_notified_at: breach.subjects_notified_at,
            subjects_notice_method: breach.subjects_notice_method,
            subjects_individually_notified_at: breach.subjects_individually_notified_at,
            rule_version: breach.rule_version,
            created_at: breach.created_at,
            updated_at: breach.updated_at,
            closed_at: breach.closed_at,
            confirmation_reference: breach.confirmation_reference,
            confirmed_at: breach.confirmed_at,
        }
    }
}
