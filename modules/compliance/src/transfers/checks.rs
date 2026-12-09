//! Bên xử lý của chính `compliance` (mã theo dõi), job chụp sổ hằng ngày và doctor `compliance.cross_border` (tách
//! khỏi `transfers.rs` cho file ngắn). Job và doctor xem mọi khách qua lý do xuyên khách [`CROSS_BORDER`].

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::privacy::{DataProcessors, Processor, ProcessorService, data_kind};
use autoxide_kernel::tenancy::{CrossTenant, TenantContext};
use autoxide_kernel::unstable::doctor::{Finding, Probe};

use super::{CrossBorderRule, ProcessorView};
use crate::service::{ComplianceService, now};

/// Lý do xuyên khách: job chụp sổ bên xử lý và doctor của chuyển dữ liệu ra nước ngoài xem mọi khách.
pub(crate) const CROSS_BORDER: CrossTenant = CrossTenant::new(
    "compliance.cross_border",
    "The daily processor register snapshot and the `doctor` check of transfers abroad go through every tenant: each \
     tenant's processors (from every module), declarations and recorded filings are read, and the snapshot is \
     written, in that tenant only.",
);

/// Bên xử lý của chính `compliance`: nhà cung cấp mã theo dõi đang bật nhận lịch sử hoạt động trên website.
pub(crate) struct TrackingProcessors(pub Arc<ComplianceService>);

#[autoxide_kernel::async_trait]
impl DataProcessors for TrackingProcessors {
    async fn processors(&self, tenant: &TenantContext) -> Result<Vec<Processor>, Error> {
        let recipients = self.0.tracking_recipients(tenant).await?;
        let mut all: Vec<Processor> = Vec::new();
        for (_, recipient) in recipients {
            let key: String = recipient
                .name
                .to_ascii_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            let key = format!("compliance.tracking_{}", key.trim_matches('_'));
            if all.iter().any(|item| item.key == key) {
                continue;
            }
            all.push(
                Processor::new(key, recipient.name, ProcessorService::Tracking)
                    .data([data_kind::ONLINE_ACTIVITY])
                    .subjects(["visitors"])
                    .country(recipient.country.as_deref())
                    .purpose("Website analytics and advertising tags the tenant turned on"),
            );
        }
        Ok(all)
    }
}

/// Job hằng ngày `compliance.processors_snapshot` (chỉ ở database điều khiển): chụp sổ của mọi khách.
pub(crate) struct SnapshotJob(pub Arc<ComplianceService>);

#[autoxide_kernel::async_trait]
impl JobHandler for SnapshotJob {
    async fn run(&self, _job: &JobContext) -> Result<(), Error> {
        let mut failed = None;
        for tenant in self.0.tenants.every_tenant(&CROSS_BORDER).await? {
            // Một khách lỗi không chặn khách khác; báo lỗi cuối cùng để job chạy lại.
            if let Err(error) = self.0.snapshot_processors(&tenant).await {
                tracing::warn!(tenant = %tenant.id(), error = %error, "processor register snapshot failed");
                failed = Some(error);
            }
        }
        failed.map_or(Ok(()), Err)
    }
}

/// Mô tả một bên cần chú ý cho doctor; `None`: không có gì để nói.
fn attention(item: &ProcessorView) -> Vec<String> {
    let mut found = Vec::new();
    let country = item.country.as_deref().unwrap_or("country unknown");
    if item.abroad && item.exemption.is_none() && !item.filed {
        let when = if item.first_transfer_unknown {
            "first transfer unknown — the filing may already be overdue".to_owned()
        } else {
            match item.filing_due_at {
                Some(due) => format!("due {}", due.to_rfc3339()),
                None => "due date known after the first daily snapshot".to_owned(),
            }
        };
        let stopped = item
            .removed_at
            .map(|at| format!(", stopped on {} — transferred, not filed", at.to_rfc3339()))
            .unwrap_or_default();
        found.push(format!("{} ({country}, {when}{stopped})", item.name));
    }
    // Chỉ nêu khi còn cần hồ sơ: đã nộp (hay ngoại lệ) thì mốc khai muộn không còn đổi gì.
    if item.first_transfer_late && item.abroad && item.exemption.is_none() && !item.filed {
        found.push(format!(
            "{}: the first transfer the tenant declared is later than when the register first saw it abroad",
            item.name
        ));
    }
    if let Some(reason) = &item.stale_reason {
        found.push(format!(
            "{}: the declaration no longer applies ({reason}), declare it again",
            item.name
        ));
    }
    if let (Some(declared), Some(known)) = (&item.declared_country, &item.module_country)
        && declared != known
    {
        found.push(format!(
            "{}: the tenant declared {declared}, the module knows {known}",
            item.name
        ));
    }
    found
}

/// Việc phải làm theo quy tắc của vùng pháp lý của MỘT khách (số ngày, tên mẫu); không có quy tắc thì nói chung.
fn steps(rule: Option<&CrossBorderRule>) -> String {
    match rule {
        Some(rule) => {
            let forms = &rule.forms;
            format!(
                "file the transfer impact assessment ({}, submitted with {}) within {} days of the first transfer, \
                 update it ({}) when recipients change, at the {}-month marks after the first submission",
                forms.assessment.as_deref().unwrap_or("its official form"),
                forms.initial.as_deref().unwrap_or("the submission form"),
                rule.filing_days,
                forms.update.as_deref().unwrap_or("the update form"),
                rule.update_months,
            )
        }
        None => {
            "file the transfer impact assessment the law of its jurisdiction asks for".to_owned()
        }
    }
}

/// Dịch vụ của người vận hành không nằm trong sổ của khách nào — nhắc ở mọi kết quả.
const OPERATOR_NOTE: &str = "The operator's own services (an OpenTelemetry collector set with \
    OTEL_EXPORTER_OTLP_ENDPOINT, log shipping, backups to a cloud) are not in any tenant's register: when they send \
    personal data abroad, the operator records that transfer in its own assessment.";

const HINT: &str = "Sending personal data to a party abroad (an AI provider, a mail service, cloud storage) is a \
    cross-border transfer; each tenant's line says what its legal rule `privacy.cross_border` asks \
    (`GET /api/v1/compliance/rules?key=privacy.cross_border`). Draft: `GET /api/v1/compliance/transfer-assessment`; \
    record the submission with `POST /api/v1/compliance/transfer-filings`; declare a country, an exception or the \
    first transfer with `PUT /api/v1/compliance/processors/{key}`. In Vietnam, household and micro businesses need \
    not send the six-monthly update, and small businesses and start-ups may choose not to until 31 December 2030 \
    (Law 91/2025 Article 38; Decree 356/2025 Article 41, with its exceptions); the first filing is still required, and \
    the server cannot tell a tenant's size, so the update reminder is shown to every tenant.";

/// `autoxide doctor`: khách gửi dữ liệu cá nhân ra nước ngoài mà chưa ghi hồ sơ, hay cần cập nhật; khai báo hết hiệu
/// lực; nước khách khai khác nước module biết. Một khách lỗi không che các khách khác: lỗi gom lại, báo cùng lúc.
pub(crate) struct CrossBorderProbe(pub Arc<ComplianceService>);

#[autoxide_kernel::async_trait]
impl Probe for CrossBorderProbe {
    async fn probe(&self) -> Finding {
        let all = match self.0.tenants.every_tenant(&CROSS_BORDER).await {
            Ok(all) => all,
            Err(error) => return Finding::failed(format!("cannot list the tenants: {error}")),
        };
        let (mut problems, mut errors) = (Vec::new(), Vec::new());
        let mut unknown = false;
        for tenant in &all {
            let views = match self.0.current_processors(tenant).await {
                Ok(views) => views,
                Err(error) => {
                    errors.push(format!(
                        "cannot read the processors of tenant {}: {error}",
                        tenant.id()
                    ));
                    continue;
                }
            };
            let found: Vec<String> = views.iter().flat_map(attention).collect();
            if found.is_empty() {
                continue;
            }
            unknown |= views.iter().any(|item| item.country.is_none() && item.abroad);
            // Quy tắc của chính khách này (vùng pháp lý mỗi khách một khác).
            let rule = match self.0.cross_border_rule(tenant, now()).await {
                Ok(rule) => rule.map(|(rule, _)| rule),
                Err(error) => {
                    errors.push(format!("cannot read the rule of tenant {}: {error}", tenant.id()));
                    continue;
                }
            };
            problems.push(format!(
                "tenant {} ({}): {}",
                tenant.id(),
                steps(rule.as_ref()),
                found.join("; ")
            ));
        }
        if !errors.is_empty() {
            errors.extend(problems);
            return Finding::failed(errors.join("; "));
        }
        if problems.is_empty() {
            return Finding::ok(format!(
                "{} tenant(s); every recipient abroad is covered by a recorded filing, exempt, or none. {OPERATOR_NOTE}",
                all.len()
            ));
        }
        let mut hint = format!("{HINT} {OPERATOR_NOTE}");
        if unknown {
            hint.push_str(
                " A recipient's country is not known: set it in the server configuration (for example \
                 AUTOXIDE_AI_COUNTRY) or declare it with `PUT /api/v1/compliance/processors/{key}`.",
            );
        }
        Finding::warning(problems.join(" | ")).with_hint(hint)
    }
}
