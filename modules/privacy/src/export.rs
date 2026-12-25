//! Xuất sổ yêu cầu và sổ sự cố ra CSV: đúng những dòng và trường danh sách REST cho người đó xem (cùng service, cùng
//! permission ở nút gốc). Khung chạy nền, kiểm lại quyền, giữ file là của kernel (`/api/v1/kernel/exports`). Địa chỉ email
//! nhận tin của yêu cầu không bao giờ ra file, như không bao giờ ra API.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::exports::{ExportColumn, ExportContext, ExportHandler, ExportRow, Exporter};
use autoxide_kernel::imports::ColumnKind;
use autoxide_kernel::pagination::{Page, PageRequest};

use crate::permissions::{BREACHES_READ, REQUESTS_READ};
use crate::service::PrivacyService;

const fn at(name: &'static str, description: &'static str) -> ExportColumn {
    ExportColumn::new(name, ColumnKind::Timestamp, description)
}

const REQUEST_COLUMNS: [ExportColumn; 25] = [
    ExportColumn::new("id", ColumnKind::Uuid, "Id of the request."),
    ExportColumn::new("user_id", ColumnKind::Uuid, "The data subject."),
    ExportColumn::text("kind", "What was asked, e.g. `access` or `delete`."),
    ExportColumn::text("status", "Status of the request."),
    ExportColumn::text("details", "What the person wrote."),
    ExportColumn::new("purpose_id", ColumnKind::Uuid, "The purpose concerned."),
    ExportColumn::text("channel", "How it was received."),
    ExportColumn::text("guardian_relation", "Who made it for a child or a represented person."),
    ExportColumn::text("guardian_name", "Name of that parent, guardian or representative."),
    at("received_at", "When it was received."),
    at("respond_by", "Deadline for the first answer."),
    at("responded_at", "When the first answer was sent."),
    at("due_at", "Deadline to carry it out, extension included."),
    ExportColumn::new("third_parties", ColumnKind::Boolean, "Third parties must act too."),
    ExportColumn::new("extension_days", ColumnKind::Integer, "Days added by the one extension."),
    ExportColumn::text("extension_reason", "Why it was extended."),
    ExportColumn::new("assignee_id", ColumnKind::Uuid, "The staff member handling it."),
    ExportColumn::text("resolution", "What was done, or why not."),
    ExportColumn::text("refusal_basis", "The legal ground it was refused on."),
    at("closed_at", "When it was closed."),
    ExportColumn::text("evidence", "Proof of a deletion, as JSON."),
    at("lifted_at", "When a completed restriction or objection was lifted."),
    ExportColumn::text("lift_reason", "Why it was lifted."),
    at("subject_deleted_at", "When the person's data was erased."),
    ExportColumn::text("rule_version", "Effective date of the deadline rules used."),
];

pub(crate) const REQUESTS_EXPORT: Exporter = Exporter::new(
    "privacy.requests",
    "The register of data subject requests with their deadlines and outcomes, one per row, oldest first.",
    REQUESTS_READ,
    &REQUEST_COLUMNS,
);

const BREACH_COLUMNS: [ExportColumn; 26] = [
    ExportColumn::new("id", ColumnKind::Uuid, "Id of the breach record."),
    ExportColumn::text("title", "Title of the breach."),
    ExportColumn::text("description", "What happened."),
    ExportColumn::text("severity", "`low`, `medium`, `high` or `critical`."),
    ExportColumn::text("status", "`open`, `contained` or `closed`."),
    ExportColumn::text("data_kinds", "Kinds of personal data concerned, separated by commas."),
    ExportColumn::new("sensitive", ColumnKind::Boolean, "Sensitive personal data is concerned."),
    ExportColumn::new(
        "special_data",
        ColumnKind::Boolean,
        "Location or biometric data is concerned.",
    ),
    ExportColumn::new("subjects_affected", ColumnKind::Integer, "Number of people affected."),
    ExportColumn::new("records_affected", ColumnKind::Integer, "Number of records affected."),
    at("occurred_at", "When it happened."),
    at("detected_at", "When it was detected."),
    ExportColumn::text("consequences", "Possible consequences."),
    ExportColumn::text("measures", "Measures taken."),
    ExportColumn::text("contact", "Contact of the personal data protection staff."),
    at("authority_due_at", "Deadline to notify the authority."),
    at("authority_notified_at", "When the authority was notified."),
    ExportColumn::text("authority_reference", "Receipt or file number of that notification."),
    at("subjects_due_at", "Deadline to notify the people affected, when the law requires it."),
    at("subjects_notified_at", "When they were first notified."),
    ExportColumn::text("subjects_notice_method", "`individual` or `public`."),
    at("subjects_individually_notified_at", "When they were notified one by one."),
    ExportColumn::text("confirmation_reference", "Number of the report confirming the breach."),
    at("confirmed_at", "When that report was drawn up."),
    at("closed_at", "When the record was closed."),
    ExportColumn::text("rule_version", "Effective date of the deadline rules used."),
];

pub(crate) const BREACHES_EXPORT: Exporter = Exporter::new(
    "privacy.breaches",
    "The register of personal data breaches and their notifications, one per row, oldest first.",
    BREACHES_READ,
    &BREACH_COLUMNS,
);

pub(crate) struct RequestsExport(pub(crate) Arc<PrivacyService>);

#[autoxide_kernel::async_trait]
impl ExportHandler for RequestsExport {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        let requests =
            self.0.requests_received(context.tenant(), context.principal(), page).await?;
        Ok(requests.map(|request| {
            ExportRow::new()
                .with("id", request.id)
                .with("user_id", request.user_id)
                .with("kind", request.kind)
                .with("status", request.status)
                .with("details", request.details)
                .with("purpose_id", request.purpose_id)
                .with("channel", request.channel)
                .with("guardian_relation", request.guardian_relation)
                .with("guardian_name", request.guardian_name)
                .with("received_at", request.received_at)
                .with("respond_by", request.respond_by)
                .with("responded_at", request.responded_at)
                .with("due_at", request.due_at)
                .with("third_parties", request.third_parties)
                .with("extension_days", request.extension_days)
                .with("extension_reason", request.extension_reason)
                .with("assignee_id", request.assignee_id)
                .with("resolution", request.resolution)
                .with("refusal_basis", request.refusal_basis)
                .with("closed_at", request.closed_at)
                .with("evidence", request.evidence)
                .with("lifted_at", request.lifted_at)
                .with("lift_reason", request.lift_reason)
                .with("subject_deleted_at", request.subject_deleted_at)
                .with("rule_version", request.rule_version)
        }))
    }
}

pub(crate) struct BreachesExport(pub(crate) Arc<PrivacyService>);

#[autoxide_kernel::async_trait]
impl ExportHandler for BreachesExport {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        let breaches =
            self.0.list_breaches(context.tenant(), context.principal(), None, page).await?;
        Ok(breaches.map(|breach| {
            ExportRow::new()
                .with("id", breach.id)
                .with("title", breach.title)
                .with("description", breach.description)
                .with("severity", breach.severity)
                .with("status", breach.status)
                .with("data_kinds", breach.data_kinds)
                .with("sensitive", breach.sensitive)
                .with("special_data", breach.special_data)
                .with("subjects_affected", breach.subjects_affected)
                .with("records_affected", breach.records_affected)
                .with("occurred_at", breach.occurred_at)
                .with("detected_at", breach.detected_at)
                .with("consequences", breach.consequences)
                .with("measures", breach.measures)
                .with("contact", breach.contact)
                .with("authority_due_at", breach.authority_due_at)
                .with("authority_notified_at", breach.authority_notified_at)
                .with("authority_reference", breach.authority_reference)
                .with("subjects_due_at", breach.subjects_due_at)
                .with("subjects_notified_at", breach.subjects_notified_at)
                .with("subjects_notice_method", breach.subjects_notice_method)
                .with("subjects_individually_notified_at", breach.subjects_individually_notified_at)
                .with("confirmation_reference", breach.confirmation_reference)
                .with("confirmed_at", breach.confirmed_at)
                .with("closed_at", breach.closed_at)
                .with("rule_version", breach.rule_version)
        }))
    }
}
