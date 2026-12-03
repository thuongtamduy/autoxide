//! Event module `compliance` phát. Payload chỉ ID và trạng thái — không email, số điện thoại, số giấy
//! tờ. Event module khác nghe có tên khai MỘT lần ở `crate::api` (hằng công khai); ở đây dùng lại hằng đó.

use autoxide_kernel::event::{Event, EventInfo};
use serde::Serialize;
use serde_json::Value;

macro_rules! events {
    ($($constant:ident, $kind:ident, $scope:ident, $name:expr, $description:literal;)*) => {
        $(
            pub(crate) const $constant: EventInfo = EventInfo::new($name, $description).$scope();

            #[derive(Debug, Serialize)]
            pub(crate) struct $kind(pub Value);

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
    INCIDENT_OPENED, IncidentOpened, about_tenant, "compliance.incident_opened", "A personal data breach was recorded (`incident_id`, `severity`, `status`, `report_due_at`).";
    INCIDENT_UPDATED, IncidentUpdated, about_tenant, "compliance.incident_updated", "A personal data breach changed (`incident_id`, `severity`, `status`, `previous_status`).";
    INCIDENT_DEADLINE_NEAR, IncidentDeadlineNear, about_tenant, "compliance.incident_deadline_near", "A personal data breach is not reported yet and a reminder milestone passed (`incident_id`, `hours_since_detection`, `report_due_at`).";
    SUBJECT_REQUEST_RECEIVED, SubjectRequestReceived, about_tenant, "compliance.subject_request_received", "A request of a data subject received through another channel was recorded (`request_id`, `kind`, `channel`, `due_at`).";
    SUBJECT_REQUEST_UPDATED, SubjectRequestUpdated, about_tenant, "compliance.subject_request_updated", "A request of a data subject changed status (`request_id`, `kind`, `status`, `previous_status`).";
    TRACKING_CHANGED, TrackingChanged, about_unit, "compliance.tracking_changed", "A tracking tag or the cookie banner of a website changed (`org_id`, `tag_id`, `provider`, `status`, `action`).";
    CASE_OPENED, CaseOpened, about_tenant, "compliance.case_opened", "A report of an infringement or a consumer complaint was received (`case_id`, `kind`, `status`, `target`, `reporter_kind`, `restricted`, `respondent_org_id`, `respondent_user_ids`).";
    CASE_UPDATED, CaseUpdated, about_tenant, "compliance.case_updated", "A case changed: note, answer of the reported party, restriction, closing (`case_id`, `kind`, `status`, `previous_status`, `target`, `restricted`).";
    CASE_DECIDED, CaseDecided, about_tenant, "compliance.case_decided", "A case was decided (`case_id`, `kind`, `status`, `decision`, `target`, `restricted`).";
    CASE_OVERDUE, CaseOverdue, about_tenant, "compliance.case_overdue", "An open case passed its deadline to acknowledge (`step` = `ack`) or to decide (`decide`) (`case_id`, `kind`, `status`, `due_at`).";
    TARGET_RESTRICTED, TargetRestricted, about_tenant, "compliance.target_restricted", "The target of a case must be hidden by the module that owns it (`case_id`, `target`, `case_kind`; contract `autoxide_kernel::unstable::moderation`).";
    TARGET_RESTORED, TargetRestored, about_tenant, "compliance.target_restored", "The target of a case may be shown again (`case_id`, `target`, `case_kind`; contract `autoxide_kernel::unstable::moderation`).";
    DISCLOSURE_RECORDED, DisclosureRecorded, about_tenant, "compliance.disclosure_recorded", "Information about a seller or user was given to a competent authority (`disclosure_id`, `case_id`, `subject`, `fields` — names only, no values).";
    RULES_IMPORTED, RulesImported, about_tenant, "compliance.rules_imported", "Legal rules were imported (`jurisdiction`, `rules`).";
}
