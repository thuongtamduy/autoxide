//! Event module `privacy` phát, ghi CÙNG transaction với thay đổi. Payload chỉ có ID, loại, trạng thái, mốc thời gian:
//! không có nội dung tự do (chi tiết yêu cầu, kết quả) — nội dung đó có thể mang dữ liệu cá nhân, nên chỉ đọc qua
//! API có permission.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use crate::entity::{Breach, Consent, Controller, Dossier, Purpose, Request, Subject};

/// What a purpose looked like.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct PurposeSnapshot {
    pub id: Uuid,
    pub key: String,
    pub name: String,
    /// Version of the notice in use.
    pub version: i32,
    /// Lowest notice version a consent still counts for. When it rises, consents to older versions stopped counting:
    /// stop processing for them until the person consents again.
    pub consent_from_version: i32,
    pub active: bool,
    /// `consent`, or a case where the law needs no consent: then consent is not asked, and only a restriction or
    /// objection stops the processing.
    pub legal_basis: String,
}

impl From<&Purpose> for PurposeSnapshot {
    fn from(purpose: &Purpose) -> Self {
        PurposeSnapshot {
            id: purpose.id,
            key: purpose.key.clone(),
            name: purpose.name.clone(),
            version: purpose.version,
            consent_from_version: purpose.consent_from_version,
            active: purpose.active,
            legal_basis: purpose.legal_basis.clone(),
        }
    }
}

/// One consent or withdrawal.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ConsentSnapshot {
    /// Id of the record in the consent history.
    pub id: Uuid,
    /// The data subject: the user id for a user, else the id of the subject (`GET /api/v1/privacy/subjects/{id}`).
    pub subject_id: Uuid,
    /// `user`, `email`, `phone` or `contact`.
    pub subject_kind: String,
    /// The user, for a subject of kind `user`; `null` for a person without an account.
    pub user_id: Option<Uuid>,
    pub purpose_id: Uuid,
    pub purpose_key: String,
    /// `true`: consent given; `false`: withdrawn, which ends the person's and the guardian's consent, but for
    /// `consent_remains`.
    pub granted: bool,
    /// `true` on a withdrawal of the answer of `party` alone (closing a request to withdraw, or locking out an account)
    /// when the consent still counts without it: do not stop processing.
    pub consent_remains: bool,
    /// Who answered: `subject` (the person), `guardian` (a parent or guardian for a child), `link` (a withdrawal
    /// link from a mail).
    pub party: String,
    pub notice_version: i32,
    pub channel: String,
    /// Set when an AI agent recorded it; `null` otherwise.
    pub agent: Option<ConsentAgentSnapshot>,
}

/// The AI agent that recorded a consent or withdrawal, and who approved it.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ConsentAgentSnapshot {
    /// The agent's API key or OAuth grant; `null` for a call through MCP with a person's own session.
    pub credential_id: Option<Uuid>,
    /// The approval request; `null` when it ran without one, as a withdrawal does.
    pub approval_id: Option<Uuid>,
    /// The person who approved it.
    pub approved_by: Option<Uuid>,
}

impl ConsentSnapshot {
    pub(crate) fn of(record: &Consent, kind: &str, purpose_key: &str) -> Self {
        ConsentSnapshot {
            id: record.id,
            subject_id: record.user_id,
            subject_kind: kind.to_owned(),
            user_id: (kind == crate::subjects::USER).then_some(record.user_id),
            purpose_id: record.purpose_id,
            purpose_key: purpose_key.to_owned(),
            granted: record.granted,
            consent_remains: false,
            party: record.party.clone(),
            notice_version: record.notice_version,
            channel: record.channel.clone(),
            agent: record.by_agent.then_some(ConsentAgentSnapshot {
                credential_id: record.agent_credential_id,
                approval_id: record.approval_id,
                approved_by: record.approved_by,
            }),
        }
    }
}

/// A data subject known to the module (without its email or phone number, which the module never keeps).
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct SubjectSnapshot {
    pub subject_id: Uuid,
    /// `user`, `email`, `phone` or `contact`.
    pub kind: String,
    /// The person record of another module, for kind `contact`.
    pub contact_id: Option<Uuid>,
    /// A birth date is recorded (whether the person is a child is then decided by age).
    pub birth_date_recorded: bool,
    /// A legal representative is recorded for this adult (consent and requests then go through them).
    pub representative_recorded: bool,
}

impl From<&Subject> for SubjectSnapshot {
    fn from(subject: &Subject) -> Self {
        SubjectSnapshot {
            subject_id: subject.subject_id,
            kind: subject.kind.clone(),
            contact_id: subject.contact_id,
            birth_date_recorded: subject.birth_date.is_some(),
            representative_recorded: subject.representative_basis.is_some(),
        }
    }
}

/// A data subject without an account whose data was exported or erased, and how far that went (without their email or
/// phone number).
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct SubjectReached {
    pub subject_id: Uuid,
    /// `email`, `phone` or `contact`.
    pub kind: String,
    /// The person record of another module, for kind `contact`.
    pub contact_id: Option<Uuid>,
    /// The other modules that exported or erased what they hold; `null`: staff left them out (`skip_modules`), so what
    /// they hold is not covered.
    pub modules: Option<Vec<String>>,
}

impl SubjectReached {
    pub(crate) fn new(subject: &Subject, modules: Option<&[&'static str]>) -> Self {
        SubjectReached {
            subject_id: subject.subject_id,
            kind: subject.kind.clone(),
            contact_id: subject.contact_id,
            modules: modules.map(|names| names.iter().map(|name| (*name).to_owned()).collect()),
        }
    }
}

/// What a data subject request looked like (without its free text).
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct RequestSnapshot {
    pub id: Uuid,
    /// The data subject.
    pub user_id: Uuid,
    pub kind: String,
    pub status: String,
    pub purpose_id: Option<Uuid>,
    pub received_at: Timestamp,
    pub respond_by: Timestamp,
    pub due_at: Timestamp,
    pub third_parties: bool,
    pub extension_days: i32,
    pub assignee_id: Option<Uuid>,
    pub responded_at: Option<Timestamp>,
    pub closed_at: Option<Timestamp>,
    /// Proof that a request to delete was carried out, set when it closes: `account_deleted` (`event_id` of the
    /// account deletion, `checked_at` and `remaining`: what each module still kept once all had handled it; `event_id` alone while the
    /// open request waits for them) or `confirmed` (`by` the staff member who closed it, `checked_at`, and
    /// `remaining`: the modules whose part of the person's data export still held entries then, with their count; `null`:
    /// not checked, the subject has no account), or `subject_erased` (`by`, and `modules`: those that erased what they held
    /// about a subject without an account, `null` when left out).
    #[schema(value_type = Option<Object>)]
    pub evidence: Option<serde_json::Value>,
    /// When a completed restriction or objection was lifted (status `lifted`).
    pub lifted_at: Option<Timestamp>,
    /// The staff member who lifted it.
    pub lifted_by: Option<Uuid>,
    /// How it was received: `self` (signed in), `link` (a request link, without an account), or the channel staff
    /// recorded it from (`paper`, `call`, `sms`, `email`, `other`).
    pub channel: String,
    /// `parent`, `guardian` or `court_appointed` when a parent or guardian made it for a child; `null`: the person.
    pub guardian_relation: Option<String>,
    /// For a rejected request: the legal ground it was refused on (`legal_bases` of the rules).
    pub refusal_basis: Option<String>,
    /// The email address left to tell how the request stands (never the address itself): `pending` (its owner has
    /// not confirmed it yet), `confirmed`, or `on_record` (the subject's own address on record); `null`: none kept.
    pub contact_status: Option<String>,
}

impl From<&Request> for RequestSnapshot {
    fn from(request: &Request) -> Self {
        RequestSnapshot {
            id: request.id,
            user_id: request.user_id,
            kind: request.kind.clone(),
            status: request.status.clone(),
            purpose_id: request.purpose_id,
            received_at: request.received_at,
            respond_by: request.respond_by,
            due_at: request.due_at,
            third_parties: request.third_parties,
            extension_days: request.extension_days,
            assignee_id: request.assignee_id,
            responded_at: request.responded_at,
            closed_at: request.closed_at,
            evidence: request.evidence.as_deref().and_then(|text| serde_json::from_str(text).ok()),
            lifted_at: request.lifted_at,
            lifted_by: request.lifted_by,
            channel: request.channel.clone(),
            guardian_relation: request.guardian_relation.clone(),
            refusal_basis: request.refusal_basis.clone(),
            contact_status: crate::request_contact::contact_status(request).map(str::to_owned),
        }
    }
}

/// Who a data subject request was assigned to. Carries no free text and nothing about the data subject.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct Assignment {
    /// The request (`GET /api/v1/privacy/requests/{id}`).
    pub request_id: Uuid,
    /// See `kind` of `POST /api/v1/privacy/me/requests`.
    pub kind: String,
    /// The staff member now handling it (possibly the one who made the change: compare with the actor).
    pub assignee_id: Uuid,
    /// Who handled it before; `null`: nobody.
    pub previous_assignee_id: Option<Uuid>,
    /// Deadline for the first answer.
    pub respond_by: Timestamp,
    /// When the first answer was sent; `null`: still to send.
    pub responded_at: Option<Timestamp>,
    /// Deadline to carry it out, extension included.
    pub due_at: Timestamp,
}

/// The data subject must be told how their request stands: it was extended, or closed as completed or rejected. Carries
/// no free text: the reason is read where the person sees the request.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct OutcomeSnapshot {
    /// The request.
    pub request_id: Uuid,
    /// The data subject (`GET /api/v1/privacy/subjects/{id}` for a person without an account).
    pub subject_id: Uuid,
    /// The user to tell, for a subject with an account; `null` for a person without one (they see it with the token
    /// of their link, `POST /api/v1/privacy/subject-requests/status`).
    pub user_id: Option<Uuid>,
    /// See `kind` of `POST /api/v1/privacy/me/requests`.
    pub kind: String,
    /// `extended` (the one extension, `extension_reason` to tell), `completed` or `rejected` (`resolution` to tell).
    pub outcome: String,
    /// Deadline to carry it out, extension included.
    pub due_at: Timestamp,
    /// When it was closed; `null` for `extended`.
    pub closed_at: Option<Timestamp>,
    /// `parent`, `guardian` or `court_appointed` when a parent or guardian made the request for a child or a person
    /// they represent: tell them, not only the person (`user_id`); `null`: the person themselves.
    pub guardian_relation: Option<String>,
}

/// Processing for a purpose must pause: a person asked to restrict it or objected to it.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct RestrictionSnapshot {
    /// The request (`GET /api/v1/privacy/requests/{id}`).
    pub request_id: Uuid,
    /// The data subject.
    pub user_id: Uuid,
    /// `restrict` or `object`.
    pub kind: String,
    /// The purpose concerned; `null`: every purpose.
    pub purpose_id: Option<Uuid>,
    /// Key of that purpose, as other modules ask `has_consent`; `null`: every purpose.
    pub purpose_key: Option<String>,
}

/// What a breach record looked like (without its free text).
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct BreachSnapshot {
    pub id: Uuid,
    pub severity: String,
    pub status: String,
    pub special_data: bool,
    pub detected_at: Timestamp,
    pub authority_due_at: Timestamp,
    pub authority_notified_at: Option<Timestamp>,
    pub subjects_due_at: Option<Timestamp>,
    pub subjects_notified_at: Option<Timestamp>,
    /// When the subjects were notified one by one (after a public notice, or as the notice itself).
    pub subjects_individually_notified_at: Option<Timestamp>,
    pub closed_at: Option<Timestamp>,
    /// When the report confirming the breach was drawn up.
    pub confirmed_at: Option<Timestamp>,
}

impl From<&Breach> for BreachSnapshot {
    fn from(breach: &Breach) -> Self {
        BreachSnapshot {
            id: breach.id,
            severity: breach.severity.clone(),
            status: breach.status.clone(),
            special_data: breach.special_data,
            detected_at: breach.detected_at,
            authority_due_at: breach.authority_due_at,
            authority_notified_at: breach.authority_notified_at,
            subjects_due_at: breach.subjects_due_at,
            subjects_notified_at: breach.subjects_notified_at,
            subjects_individually_notified_at: breach.subjects_individually_notified_at,
            closed_at: breach.closed_at,
            confirmed_at: breach.confirmed_at,
        }
    }
}

/// What a dossier version looked like (without its content).
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct DossierSnapshot {
    pub id: Uuid,
    /// Id of version 1; shared by every version of the dossier.
    pub series_id: Uuid,
    pub version: i32,
    pub kind: String,
    pub status: String,
    pub rule_version: String,
    pub superseded_by: Option<Uuid>,
    pub finalized_at: Option<Timestamp>,
    pub submitted_at: Option<Timestamp>,
    /// For a filed version: the deadline to update it after a change the law names; `null`: nothing to update.
    pub update_due_at: Option<Timestamp>,
}

impl From<&Dossier> for DossierSnapshot {
    fn from(dossier: &Dossier) -> Self {
        DossierSnapshot {
            id: dossier.id,
            series_id: dossier.series_id,
            version: dossier.version,
            kind: dossier.kind.clone(),
            status: dossier.status.clone(),
            rule_version: dossier.rule_version.clone(),
            superseded_by: dossier.superseded_by,
            finalized_at: dossier.finalized_at,
            submitted_at: dossier.submitted_at,
            update_due_at: dossier.update_due_at,
        }
    }
}

/// What the legal-entity profile looked like (without its text: only the organisation's name).
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ControllerSnapshot {
    pub id: Uuid,
    /// The organisation's name as in the profile.
    pub name: String,
    pub updated_at: Timestamp,
}

impl From<&Controller> for ControllerSnapshot {
    fn from(controller: &Controller) -> Self {
        ControllerSnapshot {
            id: controller.id,
            name: controller.name.clone(),
            updated_at: controller.updated_at,
        }
    }
}

/// A deadline is near or passed.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct Deadline {
    /// Id of the request or breach.
    pub id: Uuid,
    /// The nearest deadline not yet met.
    pub due_at: Timestamp,
    /// `true`: the deadline has passed.
    pub overdue: bool,
}

/// Someone asked for a new request link by email (whether or not the address matched a data subject).
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct RequestLinkAsk {
    /// Id of the ask: the mailing module passes it to `RequestLinks::request_link_mail`, which answers a link or a
    /// "cannot be used to get a link" mail for the same address.
    pub link_id: Uuid,
}

/// A data subject request was made with an email address that its owner must confirm before being told the outcome.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ContactAdded {
    /// Id of the request: the mailing module passes it to `ContactConfirmations::contact_confirmation`.
    pub request_id: Uuid,
}

/// Một loại event: tên + payload.
macro_rules! event {
    ($kind:ident, $payload:ty, $name:literal) => {
        #[derive(Debug, Serialize, Schema)]
        #[serde(transparent)]
        pub(crate) struct $kind(pub $payload);

        impl Event for $kind {
            const NAME: &'static str = $name;
        }
    };
}

event!(PurposeCreated, Change<PurposeSnapshot>, "privacy.purpose_created");
event!(PurposeUpdated, Change<PurposeSnapshot>, "privacy.purpose_updated");
event!(ConsentRecorded, Change<ConsentSnapshot>, "privacy.consent_recorded");
event!(RequestSubmitted, Change<RequestSnapshot>, "privacy.request_submitted");
event!(RequestUpdated, Change<RequestSnapshot>, "privacy.request_updated");
event!(RequestAssigned, Assignment, "privacy.request_assigned");
event!(RequestOutcome, OutcomeSnapshot, "privacy.request_outcome");
event!(RequestDataExported, Change<RequestSnapshot>, "privacy.request_data_exported");
event!(RequestDeadline, Deadline, "privacy.request_deadline");
event!(ProcessingRestricted, RestrictionSnapshot, "privacy.processing_restricted");
event!(ProcessingResumed, RestrictionSnapshot, "privacy.processing_resumed");
event!(BreachRecorded, Change<BreachSnapshot>, "privacy.breach_recorded");
event!(BreachUpdated, Change<BreachSnapshot>, "privacy.breach_updated");
event!(BreachDeadline, Deadline, "privacy.breach_deadline");
event!(DossierCreated, Change<DossierSnapshot>, "privacy.dossier_created");
event!(DossierUpdated, Change<DossierSnapshot>, "privacy.dossier_updated");
event!(DossierDeadline, Deadline, "privacy.dossier_deadline");
event!(DossierDeleted, Change<DossierSnapshot>, "privacy.dossier_deleted");
event!(ControllerUpdated, Change<ControllerSnapshot>, "privacy.controller_updated");
event!(SubjectRegistered, Change<SubjectSnapshot>, "privacy.subject_registered");
event!(SubjectUpdated, Change<SubjectSnapshot>, "privacy.subject_updated");
event!(SubjectErased, SubjectReached, "privacy.subject_erased");
event!(SubjectDataExported, SubjectReached, "privacy.subject_data_exported");
event!(RequestLinkRequested, RequestLinkAsk, "privacy.request_link_requested");
event!(RequestContactAdded, ContactAdded, "privacy.request_contact_added");

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        EventInfo::of::<PurposeCreated>("A processing purpose was declared.").about_tenant(),
        EventInfo::of::<PurposeUpdated>(
            "A processing purpose changed, or a new version of its notice was published. Consents stop counting \
             when `after.active` is `false` or `after.consent_from_version` rose above the version they were given to \
             (a notice requiring consent again, or a key change).",
        )
        .about_tenant(),
        EventInfo::of::<ConsentRecorded>(
            "A person, or the parent or guardian of a child, gave or withdrew consent to a purpose \
             (`after.granted`, `after.party`). Stop processing for that purpose and subject (`after.subject_id`) when \
             it is `false`, unless `after.consent_remains` is `true`.",
        )
        .about_tenant(),
        EventInfo::of::<SubjectRegistered>(
            "A data subject without an account (an email address, a phone number, a person record of another module) \
             was registered, or a user got a subject record. Carries no email or phone number.",
        )
        .about_tenant(),
        EventInfo::of::<SubjectUpdated>(
            "The birth date of a data subject was recorded, changed or cleared: whether their consent counts may have \
             changed (a child needs a parent's or guardian's consent).",
        )
        .about_tenant(),
        EventInfo::of::<SubjectErased>(
            "A data subject without an account was erased: their identifier, birth date and current consents are gone; \
             the consent history stays under the bare id, with the proof of consents given kept for a limited time \
             (`privacy.consent_proof`). `modules`: the other modules that \
             erased what they held about them first; `null` when staff left them out.",
        )
        .about_tenant(),
        EventInfo::of::<SubjectDataExported>(
            "The data held about a data subject without an account was exported for them by a staff member. `modules`: \
             the other modules included; `null` when staff left them out.",
        )
        .about_tenant(),
        EventInfo::of::<RequestLinkRequested>(
            "Someone asked for a new request link by email. Recorded for every ask, whether or not the address \
             matched a data subject, so receivers cannot tell who is in the records. Carries only `link_id`: the \
             mailing module gets the mail to send from `RequestLinks`: a link with a token, or a mail saying the \
             address cannot be used to get one (`None` when the ask was cleaned up).",
        )
        .about_tenant(),
        EventInfo::of::<RequestContactAdded>(
            "A data subject request was made with an email address that is not the subject's own address on record \
             (a parent or guardian, staff recording it). Carries no address and no token: the mailing module gets both \
             from `ContactConfirmations` and asks the owner to confirm; until then no outcome is mailed there.",
        )
        .about_tenant(),
        EventInfo::of::<RequestSubmitted>("A data subject request was received.").about_tenant(),
        EventInfo::of::<RequestUpdated>(
            "A data subject request changed: answered, assigned, extended or closed.",
        )
        .about_tenant(),
        EventInfo::of::<RequestAssigned>(
            "A data subject request was assigned to a staff member, or to another one: tell `assignee_id`.",
        )
        .about_tenant(),
        EventInfo::of::<RequestOutcome>(
            "Tell the data subject how their request stands: extended once (`outcome: extended`, with the new \
             `due_at`), or closed as `completed` or `rejected`. The reason is free text, so it is not in the event: \
             the person reads it with the request (signed in, or through their link's token).",
        )
        .about_tenant(),
        EventInfo::of::<RequestDataExported>(
            "The data of a request's subject was exported for them by a staff member.",
        )
        .about_tenant(),
        EventInfo::of::<ProcessingRestricted>(
            "A person asked to restrict, or objected to, the processing of their data for a purpose (`purpose_key`; \
             `null`: every purpose). Pause that processing now: `Consents::has_consent` answers `false` and \
             `Consents::is_restricted` `true` from now on, until the request is rejected or the person consents to \
             the purpose again.",
        )
        .about_tenant(),
        EventInfo::of::<ProcessingResumed>(
            "A request to restrict, or objection to, the processing of a person's data was rejected, or cancelled \
             because the account was deleted: that restriction no longer applies (`purpose_key`; `null`: every \
             purpose). `Consents::has_consent` and `Consents::is_restricted` answer from the person's remaining \
             requests and consents again.",
        )
        .about_tenant(),
        EventInfo::of::<RequestDeadline>(
            "A data subject request is close to its legal deadline, or past it (`overdue`).",
        )
        .about_tenant(),
        EventInfo::of::<BreachRecorded>("A personal data breach was recorded.").about_tenant(),
        EventInfo::of::<BreachUpdated>(
            "A personal data breach record changed, or a notification was recorded.",
        )
        .about_tenant(),
        EventInfo::of::<BreachDeadline>(
            "A notification about a personal data breach is close to its legal deadline, or past it (`overdue`).",
        )
        .about_tenant(),
        EventInfo::of::<DossierCreated>(
            "A processing register or impact assessment dossier was started, or a new version of one was drafted.",
        )
        .about_tenant(),
        EventInfo::of::<DossierUpdated>(
            "A dossier draft changed, was completed (`final`), was filed with the authority (`submitted`) or was \
             replaced by a newer version (`superseded_by`).",
        )
        .about_tenant(),
        EventInfo::of::<DossierDeleted>("A dossier draft was discarded.").about_tenant(),
        EventInfo::of::<DossierDeadline>(
            "A filed impact assessment must be updated (a new purpose, or new data protection contacts) and the \
             deadline is near, or past it (`overdue`).",
        )
        .about_tenant(),
        EventInfo::of::<ControllerUpdated>(
            "The tenant's legal-entity profile for personal data protection was set or changed. Dossiers already \
             completed keep the copy they were made with.",
        )
        .about_tenant(),
    ]
}

pub(crate) fn purpose_subject(id: Uuid) -> Option<String> {
    Some(format!("privacy.purpose:{id}"))
}

pub(crate) fn request_subject(id: Uuid) -> Option<String> {
    Some(format!("privacy.request:{id}"))
}

pub(crate) fn breach_subject(id: Uuid) -> Option<String> {
    Some(format!("privacy.breach:{id}"))
}

pub(crate) fn dossier_subject(id: Uuid) -> Option<String> {
    Some(format!("privacy.dossier:{id}"))
}

pub(crate) fn controller_subject(id: Uuid) -> Option<String> {
    Some(format!("privacy.controller:{id}"))
}

pub(crate) fn subject_subject(id: Uuid) -> Option<String> {
    Some(format!("privacy.subject:{id}"))
}
