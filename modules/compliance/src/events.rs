//! Event module `compliance` phát. Payload chỉ ID và trạng thái — không email, số điện thoại, số giấy
//! tờ. Event module khác nghe có tên khai MỘT lần ở `crate::api` (hằng công khai); ở đây dùng lại hằng đó.
//!
//! Mỗi event một kiểu payload (`EventInfo::of::<Kiểu>`): schema của kiểu vào `docs/events.json`, outbox từ chối
//! ghi event bằng kiểu khác. JSON trên dây giữ đúng như khi payload còn dựng bằng `json!` (test cuối file).

use autoxide_kernel::event::{Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use crate::entity::{case, incident, kyc_profile, website};

// Khai hằng `EventInfo` và nối kiểu payload với tên event: `impl Event` cho kiểu đó. `$name` là biểu thức để dùng
// lại hằng tên công khai ở `crate::api` (module khác nghe theo tên đó).
macro_rules! events {
    ($($constant:ident, $kind:ident, $scope:ident, $name:expr, $description:literal;)*) => {
        $(
            pub(crate) const $constant: EventInfo = EventInfo::of::<$kind>($description).$scope();

            impl Event for $kind {
                const NAME: &'static str = $name;
            }
        )*

        pub(crate) fn all() -> Vec<EventInfo> {
            vec![$($constant),*]
        }
    };
}

events! {
    KYC_SUBMITTED, KycSubmitted, about_tenant, "compliance.kyc_submitted", "An identity verification started or documents were sent (`profile_id`, `subject_kind`, `subject_id`, `status`).";
    KYC_VERIFIED, KycVerified, about_tenant, crate::api::KYC_VERIFIED, "An identity was verified (`profile_id`, `subject_kind`, `subject_id`, `status`, `expires_at`).";
    KYC_REJECTED, KycRejected, about_tenant, crate::api::KYC_REJECTED, "An identity verification was refused (`profile_id`, `subject_kind`, `subject_id`, `status`, `reason_code`).";
    KYC_INFO_REQUESTED, KycInfoRequested, about_tenant, "compliance.kyc_info_requested", "More information was asked for a verification (`profile_id`, `subject_kind`, `subject_id`).";
    KYC_EXPIRED, KycExpired, about_tenant, crate::api::KYC_EXPIRED, "A verified identity reached its end date (`profile_id`, `subject_kind`, `subject_id`).";
    KYC_DETAILS_RECORDED, KycDetailsRecorded, about_tenant, "compliance.kyc_details_recorded", "A reviewer recorded seller details of an identity profile (`profile_id`, `subject_kind`, `subject_id`, `fields` — names only, no values).";
    KYC_REVOKED, KycRevoked, about_tenant, crate::api::KYC_REVOKED, "A verified identity was revoked (`profile_id`, `subject_kind`, `subject_id`, `reason_code`).";
    DOCUMENT_VERSION_PUBLISHED, DocumentVersionPublished, about_tenant, "compliance.document_version_published", "A new version of a legal document was published (`document_id`, `kind`, `version`, `requires_reacceptance`).";
    DOCUMENT_ACCEPTED, DocumentAccepted, about_tenant, "compliance.document_accepted", "A legal document version was accepted (`document_id`, `version`, `subject_kind`, `subject_id`, `channel`).";
    CONSENT_GRANTED, ConsentGranted, about_tenant, "compliance.consent_granted", "A consent was given (`consent_id`, `purpose`, `scope`, `channel`).";
    CONSENT_WITHDRAWN, ConsentWithdrawn, about_tenant, crate::api::CONSENT_WITHDRAWN, "A consent was withdrawn (`consent_id`, `purpose`, `scope`, `channel`).";
    PHONE_VERIFIED, PhoneVerified, about_tenant, crate::api::PHONE_VERIFIED, "A user confirmed a phone number with a one-time code (`user_id`).";
    PHONE_UNLOCKED, PhoneUnlocked, about_tenant, "compliance.phone_unlocked", "An administrator unlocked sign-in codes for a phone number locked after too many wrong codes (`phone_key`: the tenant's key of the number, not the number).";
    PHONE_REMOVED, PhoneRemoved, about_tenant, crate::api::PHONE_REMOVED, "A user removed their verified phone number (`user_id`).";
    POLICY_UPDATED, PolicyUpdated, about_tenant, "compliance.policy_updated", "A compliance policy of the tenant was set (`key`).";
    LEGAL_PROFILE_UPDATED, LegalProfileUpdated, about_unit, "compliance.legal_profile_updated", "A legal (owner) profile was created or changed (`profile_id`, `org_id`).";
    WEBSITE_CREATED, WebsiteCreated, about_unit, "compliance.website_created", "A website was added for the Ministry of Industry and Trade checklist (`website_id`, `org_id`, `domain`, `kind`).";
    WEBSITE_UPDATED, WebsiteUpdated, about_unit, "compliance.website_updated", "A website or its linked mandatory pages changed (`website_id`, `org_id`, `domain`, `kind`).";
    WEBSITE_STATUS_CHANGED, WebsiteStatusChanged, about_unit, crate::api::WEBSITE_STATUS_CHANGED, "The notification / registration status of a website with the Ministry of Industry and Trade changed (`website_id`, `org_id`, `domain`, `kind`, `status`, `previous_status`).";
    PURPOSE_UPDATED, PurposeUpdated, about_tenant, "compliance.purpose_updated", "A processing purpose of the tenant was added or changed (`key`, `legal_basis`, `active`).";
    RESIDENCY_CHANGED, ResidencyChanged, about_tenant, "compliance.residency_changed", "Where the tenant must keep its data changed (`data_residency`, `previous`).";
    PROCESSOR_DECLARED, ProcessorDeclared, about_tenant, "compliance.processor_declared", "The tenant declared the country of a data processor, an exception for it or its first transfer (`key`, `country`, `exemption`, `first_transfer_at`).";
    TRANSFER_FILING_RECORDED, TransferFilingRecorded, about_tenant, "compliance.transfer_filing_recorded", "The tenant recorded that it submitted the impact assessment of transfers abroad (`filing_id`, `kind`, `submitted_at`, `processors`).";
    INCIDENT_OPENED, IncidentOpened, about_tenant, "compliance.incident_opened", "A personal data breach was recorded (`incident_id`, `severity`, `status`, `report_due_at`).";
    INCIDENT_UPDATED, IncidentUpdated, about_tenant, "compliance.incident_updated", "A personal data breach changed (`incident_id`, `severity`, `status`, `previous_status`).";
    INCIDENT_DEADLINE_NEAR, IncidentDeadlineNear, about_tenant, "compliance.incident_deadline_near", "A personal data breach is not reported yet and a reminder milestone passed (`incident_id`, `hours_since_detection`, `report_due_at`).";
    SUBJECT_REQUEST_RECEIVED, SubjectRequestReceived, about_tenant, "compliance.subject_request_received", "A request of a data subject received through another channel was recorded (`request_id`, `kind`, `channel`, `due_at`).";
    SUBJECT_REQUEST_UPDATED, SubjectRequestUpdated, about_tenant, "compliance.subject_request_updated", "A request of a data subject changed status (`request_id`, `kind`, `status`, `previous_status`).";
    TRACKING_CHANGED, TrackingChanged, about_unit, "compliance.tracking_changed", "A tracking tag or the cookie banner of a website changed (`org_id`, `tag_id`, `provider`, `status`, `action`).";
    CASE_OPENED, CaseOpened, about_tenant, "compliance.case_opened", "A report of an infringement or a consumer complaint was received (`case_id`, `kind`, `status`, `target`, `reporter_kind`, `restricted`, `respondent_org_id`, `respondent_user_ids`).";
    CASE_UPDATED, CaseUpdated, about_tenant, "compliance.case_updated", "A case changed: note, answer of the reported party, restriction, closing (`case_id`, `kind`, `status`, `previous_status`, `target`, `restricted`).";
    CASE_DECIDED, CaseDecided, about_tenant, "compliance.case_decided", "A case was decided (`case_id`, `kind`, `status`, `decision`, `target`, `restricted`).";
    CASE_OVERDUE, CaseOverdue, about_tenant, "compliance.case_overdue", "An open case passed its deadline to acknowledge (`step` = `ack`), to temporarily remove the target at a rights holder's request (`restrict`) or to decide (`decide`) (`case_id`, `kind`, `status`, `due_at`).";
    TARGET_RESTRICTED, TargetRestricted, about_tenant, "compliance.target_restricted", "The target of a case must be hidden by the module that owns it (`case_id`, `target`, `case_kind`; contract `autoxide_kernel::unstable::moderation`).";
    TARGET_RESTORED, TargetRestored, about_tenant, "compliance.target_restored", "The target of a case may be shown again (`case_id`, `target`, `case_kind`; contract `autoxide_kernel::unstable::moderation`).";
    DISCLOSURE_RECORDED, DisclosureRecorded, about_tenant, "compliance.disclosure_recorded", "Information about a seller or user was given to a competent authority (`disclosure_id`, `case_id`, `subject`, `fields` — names only, no values).";
    RULES_IMPORTED, RulesImported, about_tenant, "compliance.rules_imported", "Legal rules were imported (`jurisdiction`, `rules`).";
}

// ---- Ảnh chụp bản ghi (dùng chung cho các event của cùng một loại bản ghi) ------------------------

/// An identity (KYC) profile, as events tell it: its result only, never the person's data or document number.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct KycProfileSnapshot {
    pub profile_id: Uuid,
    /// `user`, `org`, `email` or `reference`.
    pub subject_kind: String,
    /// The subject's id, of the kind `subject_kind`.
    pub subject_id: String,
    /// `draft`, `pending`, `needs_info`, `verified`, `rejected`, `expired` or `revoked`.
    pub status: String,
    /// Why the verification was refused or revoked; `null` otherwise.
    pub reason_code: Option<String>,
    /// When a verified identity stops being valid; `null` when not verified.
    pub expires_at: Option<Timestamp>,
}

impl KycProfileSnapshot {
    pub(crate) fn of(row: &kyc_profile::Model) -> Self {
        KycProfileSnapshot {
            profile_id: row.id,
            subject_kind: row.subject_kind.clone(),
            subject_id: row.subject_id.clone(),
            status: row.status.clone(),
            reason_code: row.reason_code.clone(),
            expires_at: row.expires_at,
        }
    }
}

/// A consent, as events tell it (no contact data of the person).
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ConsentSnapshot {
    pub consent_id: Uuid,
    /// The purpose consented to.
    pub purpose: String,
    /// What the consent covers.
    pub scope: String,
    /// Where the consent was given or withdrawn.
    pub channel: String,
    /// Whether the consent was in force just before this change (a withdrawal of a consent that was never granted
    /// or already withdrawn has `false`).
    pub was_granted: bool,
}

/// A website on the Ministry of Industry and Trade checklist, as events tell it.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct WebsiteSnapshot {
    pub website_id: Uuid,
    /// The organization unit that owns the website.
    pub org_id: Uuid,
    /// The website's domain.
    pub domain: String,
    /// The kind of website.
    pub kind: String,
}

impl WebsiteSnapshot {
    pub(crate) fn of(row: &website::Model) -> Self {
        WebsiteSnapshot {
            website_id: row.id,
            org_id: row.org_id,
            domain: row.domain.clone(),
            kind: row.website_kind.clone(),
        }
    }
}

/// A personal data breach, as events tell it.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct IncidentSnapshot {
    pub incident_id: Uuid,
    /// How serious the breach is.
    pub severity: String,
    /// The breach's status.
    pub status: String,
    /// When the breach must be reported to the authority.
    pub report_due_at: Timestamp,
}

impl IncidentSnapshot {
    pub(crate) fn of(row: &incident::Model) -> Self {
        IncidentSnapshot {
            incident_id: row.id,
            severity: row.severity.clone(),
            status: row.status.clone(),
            report_due_at: row.report_due_at,
        }
    }
}

/// A case (report of an infringement or consumer complaint), as events tell it: never the reporter's identity.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct CaseSnapshot {
    pub case_id: Uuid,
    /// `ip_infringement`, `counterfeit`, `prohibited_goods`, `consumer_complaint` or `other`.
    pub kind: String,
    /// The case's status.
    pub status: String,
    /// What the case is about, in the form `<module>.<kind>:<id>`.
    pub target: String,
    /// Who reported: a kind, not an identity.
    pub reporter_kind: String,
    /// Whether the target is hidden because of the case.
    pub restricted: bool,
    /// The decision so far.
    pub decision: String,
    /// The organization unit reported; `null` when not known.
    pub respondent_org_id: Option<Uuid>,
}

impl CaseSnapshot {
    pub(crate) fn of(row: &case::Model) -> Self {
        CaseSnapshot {
            case_id: row.id,
            kind: row.kind.clone(),
            status: row.status.clone(),
            target: row.target.clone(),
            reporter_kind: row.reporter_kind.clone(),
            restricted: row.restricted,
            decision: row.decision.clone(),
            respondent_org_id: row.respondent_org_id,
        }
    }
}

// Cùng hình dạng `autoxide_kernel::unstable::moderation::Restriction` (hợp đồng module khác đọc lại bằng kiểu đó);
// kiểu riêng ở đây vì kiểu của kernel không có schema.
/// The target of a case to hide or show again (contract `autoxide_kernel::unstable::moderation`): only IDs and
/// kinds, never the reporter's name.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct RestrictionNotice {
    /// The case that caused the change.
    pub case_id: Uuid,
    /// Target, in the form `<module>.<kind>:<id>` (e.g. `content.entry:0190...`).
    pub target: String,
    /// Kind of case (`ip_infringement`, `counterfeit`, `prohibited_goods`, `consumer_complaint`, `other`).
    pub case_kind: String,
}

impl RestrictionNotice {
    pub(crate) fn of(row: &case::Model) -> Self {
        RestrictionNotice {
            case_id: row.id,
            target: row.target.clone(),
            case_kind: row.kind.clone(),
        }
    }
}

// Một kiểu payload bọc một ảnh chụp: serde ghi đúng JSON của trường bên trong (newtype), schema cũng là của nó.
macro_rules! snapshot_payload {
    ($($kind:ident($snapshot:ident), $name:literal;)*) => {
        $(
            #[doc = concat!("Payload of `", $name, "`.")]
            #[derive(Debug, Serialize, Schema)]
            pub(crate) struct $kind(pub $snapshot);
        )*
    };
}

snapshot_payload! {
    KycSubmitted(KycProfileSnapshot), "compliance.kyc_submitted";
    KycVerified(KycProfileSnapshot), "compliance.kyc_verified";
    KycRejected(KycProfileSnapshot), "compliance.kyc_rejected";
    KycInfoRequested(KycProfileSnapshot), "compliance.kyc_info_requested";
    KycExpired(KycProfileSnapshot), "compliance.kyc_expired";
    KycRevoked(KycProfileSnapshot), "compliance.kyc_revoked";
    ConsentGranted(ConsentSnapshot), "compliance.consent_granted";
    ConsentWithdrawn(ConsentSnapshot), "compliance.consent_withdrawn";
    WebsiteCreated(WebsiteSnapshot), "compliance.website_created";
    IncidentOpened(IncidentSnapshot), "compliance.incident_opened";
    TargetRestricted(RestrictionNotice), "compliance.target_restricted";
    TargetRestored(RestrictionNotice), "compliance.target_restored";
}

// ---- Payload riêng ----------------------------------------------------------------------------

// `flatten`: trường của ảnh chụp nằm ngay ở gốc JSON (như `json!` cũ thêm khoá vào cùng đối tượng).
/// Payload of `compliance.kyc_details_recorded`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct KycDetailsRecorded {
    #[serde(flatten)]
    pub profile: KycProfileSnapshot,
    /// Names of the seller details recorded, never their values.
    pub fields: Vec<String>,
}

/// Payload of `compliance.document_version_published`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DocumentVersionPublished {
    pub document_id: Uuid,
    /// The kind of legal document.
    pub kind: String,
    /// The published version number.
    pub version: i32,
    /// Whether people who accepted an older version must accept again.
    pub requires_reacceptance: bool,
}

/// Payload of `compliance.document_accepted`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DocumentAccepted {
    pub document_id: Uuid,
    /// The accepted version number.
    pub version: i32,
    /// The kind of subject who accepted (e.g. `user`, `email`).
    pub subject_kind: String,
    /// The subject's id; `null` when the subject is an email address (never sent).
    pub subject_id: Option<String>,
    /// `web`, `mobile_app`, `api`, `mcp` or `in_store`.
    pub channel: String,
}

/// Payload of `compliance.phone_verified`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PhoneVerified {
    /// The user; the phone number itself is never sent.
    pub user_id: Uuid,
}

/// Payload of `compliance.phone_removed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PhoneRemoved {
    /// The user; the phone number itself is never sent.
    pub user_id: Uuid,
}

/// Payload of `compliance.phone_unlocked`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PhoneUnlocked {
    /// The tenant's key of the phone number (a keyed hash), not the number.
    pub phone_key: String,
}

/// Payload of `compliance.policy_updated`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PolicyUpdated {
    /// The policy's key.
    pub key: String,
}

/// Payload of `compliance.legal_profile_updated`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct LegalProfileUpdated {
    pub profile_id: Uuid,
    /// The organization unit the profile belongs to.
    pub org_id: Uuid,
    /// `true` when the profile was created, `false` when it was changed.
    pub created: bool,
}

/// Payload of `compliance.website_updated`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct WebsiteUpdated {
    #[serde(flatten)]
    pub website: WebsiteSnapshot,
    /// The mandatory page linked or unlinked; absent when the website itself changed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_kind: Option<String>,
}

/// Payload of `compliance.website_status_changed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct WebsiteStatusChanged {
    #[serde(flatten)]
    pub website: WebsiteSnapshot,
    /// The status with the Ministry of Industry and Trade after the change.
    pub status: String,
    /// The status before the change.
    pub previous_status: String,
}

/// Payload of `compliance.purpose_updated`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PurposeUpdated {
    /// The purpose's key.
    pub key: String,
    /// The legal basis of the processing.
    pub legal_basis: String,
    /// Whether the purpose is in use.
    pub active: bool,
}

/// Payload of `compliance.residency_changed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ResidencyChanged {
    /// Country where the tenant's data must stay (ISO 3166-1 alpha-2); `null`: no requirement.
    pub data_residency: Option<String>,
    /// The requirement before the change; `null`: none.
    pub previous: Option<String>,
}

/// Payload of `compliance.processor_declared`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ProcessorDeclared {
    /// The processor, `<module>.<name>`.
    pub key: String,
    /// Country declared (ISO 3166-1 alpha-2); `null`: the module's.
    pub country: Option<String>,
    /// Exception of the legal rule declared; `null`: none.
    pub exemption: Option<String>,
    /// First transfer declared; `null`: not declared.
    pub first_transfer_at: Option<autoxide_kernel::time::Timestamp>,
}

/// Payload of `compliance.transfer_filing_recorded`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TransferFilingRecorded {
    pub filing_id: Uuid,
    /// `initial` or `update`.
    pub kind: String,
    pub submitted_at: Timestamp,
    /// How many processors the filing covers.
    pub processors: usize,
}

/// Payload of `compliance.incident_updated`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct IncidentUpdated {
    #[serde(flatten)]
    pub incident: IncidentSnapshot,
    /// The status before the change.
    pub previous_status: String,
}

/// Payload of `compliance.incident_deadline_near`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct IncidentDeadlineNear {
    pub incident_id: Uuid,
    /// The reminder milestone passed, in hours since the breach was detected.
    pub hours_since_detection: i64,
    /// When the breach must be reported to the authority.
    pub report_due_at: Timestamp,
}

/// Payload of `compliance.subject_request_received`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SubjectRequestReceived {
    pub request_id: Uuid,
    /// The kind of request.
    pub kind: String,
    /// Where the request was received.
    pub channel: String,
    /// When the request must be answered.
    pub due_at: Timestamp,
    /// When the request must be carried out; `null` when no such deadline applies.
    pub fulfil_due_at: Option<Timestamp>,
}

/// Payload of `compliance.subject_request_updated`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SubjectRequestUpdated {
    pub request_id: Uuid,
    /// The kind of request.
    pub kind: String,
    /// The status after the change.
    pub status: String,
    /// The status before the change.
    pub previous_status: String,
}

/// Payload of `compliance.tracking_changed`: a tag changed (`tag_id`, `provider`, `status` set) or the cookie banner
/// changed (`action` = `banner_updated`, the three tag fields `null`).
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TrackingChanged {
    /// The organization unit (website) concerned.
    pub org_id: Uuid,
    /// The tag; `null` for a banner change.
    pub tag_id: Option<Uuid>,
    /// The tag's provider; `null` for a banner change.
    pub provider: Option<String>,
    /// The tag's status; `null` for a banner change.
    pub status: Option<String>,
    /// What happened (e.g. `banner_updated`).
    pub action: String,
}

/// Payload of `compliance.case_opened`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CaseOpened {
    #[serde(flatten)]
    pub case: CaseSnapshot,
    /// Users who may answer the case for the reported party.
    pub respondent_user_ids: Vec<Uuid>,
}

/// Payload of `compliance.case_updated`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CaseUpdated {
    #[serde(flatten)]
    pub case: CaseSnapshot,
    /// The status before the change.
    pub previous_status: String,
}

/// Payload of `compliance.case_decided`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CaseDecided {
    #[serde(flatten)]
    pub case: CaseSnapshot,
    /// The status before the decision.
    pub previous_status: String,
}

/// Payload of `compliance.case_overdue`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CaseOverdue {
    pub case_id: Uuid,
    /// The kind of case.
    pub kind: String,
    /// The case's status.
    pub status: String,
    /// `ack`: not acknowledged in time; `restrict`: the target not temporarily removed in time at a rights holder's
    /// request; `decide`: not decided in time.
    pub step: String,
    /// The deadline that passed.
    pub due_at: Timestamp,
}

/// Payload of `compliance.disclosure_recorded`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DisclosureRecorded {
    pub disclosure_id: Uuid,
    /// The case the disclosure answers; `null` when none.
    pub case_id: Option<Uuid>,
    /// Whose information was given, as `<kind>:<id>`.
    pub subject: String,
    /// Names of the fields given, never their values.
    pub fields: Vec<String>,
}

/// Payload of `compliance.rules_imported`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RulesImported {
    /// The jurisdiction of the rules (e.g. `VN`).
    pub jurisdiction: String,
    /// How many rule versions were added.
    pub rules: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Hai event này là hợp đồng với kernel (`unstable::moderation`): tên phải khớp hằng ở đó.
    #[test]
    fn ten_event_kiem_duyet_khop_kernel() {
        use autoxide_kernel::unstable::moderation;
        assert_eq!(TARGET_RESTRICTED.name(), moderation::TARGET_RESTRICTED);
        assert_eq!(TARGET_RESTORED.name(), moderation::TARGET_RESTORED);
    }

    fn case() -> CaseSnapshot {
        CaseSnapshot {
            case_id: Uuid::nil(),
            kind: "counterfeit".into(),
            status: "received".into(),
            target: "catalog.product:1".into(),
            reporter_kind: "public".into(),
            restricted: false,
            decision: "none".into(),
            respondent_org_id: None,
        }
    }

    // JSON trên dây giữ đúng như khi payload còn dựng bằng `json!`.
    #[test]
    fn json_tren_day_khong_doi() {
        // KYC: trường `null` vẫn có khoá; `fields` nằm cùng cấp với hồ sơ.
        let id = Uuid::now_v7();
        let profile = KycProfileSnapshot {
            profile_id: id,
            subject_kind: "user".into(),
            subject_id: "u1".into(),
            status: "verified".into(),
            reason_code: None,
            expires_at: Some(Timestamp::UNIX_EPOCH),
        };
        let old = json!({
            "profile_id": id, "subject_kind": "user", "subject_id": "u1", "status": "verified",
            "reason_code": null, "expires_at": Timestamp::UNIX_EPOCH,
        });
        assert_eq!(serde_json::to_value(KycVerified(profile.clone())).unwrap(), old);
        let mut with_fields = old.clone();
        with_fields["fields"] = json!(["address", "birth_date"]);
        let details =
            KycDetailsRecorded { profile, fields: vec!["address".into(), "birth_date".into()] };
        assert_eq!(serde_json::to_value(&details).unwrap(), with_fields);

        // Vụ việc: `respondent_org_id` `null` vẫn có; thêm khoá cùng cấp.
        let opened = CaseOpened { case: case(), respondent_user_ids: vec![id] };
        let old_case = json!({
            "case_id": Uuid::nil(), "kind": "counterfeit", "status": "received", "target": "catalog.product:1",
            "reporter_kind": "public", "restricted": false, "decision": "none", "respondent_org_id": null,
        });
        let mut old_opened = old_case.clone();
        old_opened["respondent_user_ids"] = json!([id]);
        assert_eq!(serde_json::to_value(&opened).unwrap(), old_opened);
        let mut old_decided = old_case.clone();
        old_decided["previous_status"] = json!("acknowledged");
        let decided = CaseDecided { case: case(), previous_status: "acknowledged".into() };
        assert_eq!(serde_json::to_value(&decided).unwrap(), old_decided);

        // Đích bị ẩn: cùng JSON với `Restriction` của kernel (module khác đọc lại bằng kiểu đó).
        let notice = TargetRestricted(RestrictionNotice {
            case_id: id,
            target: "content.entry:7".into(),
            case_kind: "other".into(),
        });
        let kernel =
            autoxide_kernel::unstable::moderation::Restriction::new(id, "content.entry:7", "other");
        assert_eq!(serde_json::to_value(&notice).unwrap(), serde_json::to_value(&kernel).unwrap());

        // Website: `page_kind` vắng thì không có khoá, có thì có.
        let site = WebsiteSnapshot {
            website_id: id,
            org_id: id,
            domain: "shop.example".into(),
            kind: "sales".into(),
        };
        let old_site =
            json!({"website_id": id, "org_id": id, "domain": "shop.example", "kind": "sales"});
        let updated = WebsiteUpdated { website: site.clone(), page_kind: None };
        assert_eq!(serde_json::to_value(&updated).unwrap(), old_site);
        let mut old_page = old_site.clone();
        old_page["page_kind"] = json!("privacy");
        let updated = WebsiteUpdated { website: site, page_kind: Some("privacy".into()) };
        assert_eq!(serde_json::to_value(&updated).unwrap(), old_page);

        // Banner cookie: ba trường của thẻ là `null` (có khoá).
        let banner = TrackingChanged {
            org_id: id,
            tag_id: None,
            provider: None,
            status: None,
            action: "banner_updated".into(),
        };
        assert_eq!(
            serde_json::to_value(&banner).unwrap(),
            json!({"org_id": id, "tag_id": null, "provider": null, "status": null, "action": "banner_updated"})
        );

        // Chấp nhận bằng email: `subject_id` `null`.
        let accepted = DocumentAccepted {
            document_id: id,
            version: 2,
            subject_kind: "email".into(),
            subject_id: None,
            channel: "web".into(),
        };
        assert_eq!(
            serde_json::to_value(&accepted).unwrap(),
            json!({"document_id": id, "version": 2, "subject_kind": "email", "subject_id": null, "channel": "web"})
        );
    }

    #[test]
    fn moi_event_co_schema_payload() {
        assert!(all().iter().all(|info| info.payload_schema().is_some()));
        // Trường của ảnh chụp `flatten` vào schema của payload.
        let schema = CASE_OPENED.payload_schema().unwrap().to_string();
        assert!(schema.contains("respondent_user_ids") && schema.contains("case_id"));
    }
}
