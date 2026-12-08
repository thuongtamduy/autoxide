//! Chuyển dữ liệu cá nhân ra nước ngoài (G22 mục 5; căn cứ ở `docs/DECISIONS.md` "Chuyển dữ liệu ra nước ngoài",
//! "Sổ bên xử lý"; do AI rà 08/12/2026):
//!
//! - **Sổ bên xử lý** (`register.rs`): mọi module nộp `dyn DataProcessors` (kernel); `compliance` gộp theo khách, áp
//!   khai báo của khách (nước, ngoại lệ của luật, lần chuyển đầu) — khai báo gắn với tên và nước module khai lúc đó,
//!   bên đổi thì hết hiệu lực — so với nước của quy tắc `privacy.cross_border`.
//! - **Bản chụp hằng ngày** (`compliance_processors`): `first_seen_at` là lần đầu sổ thấy bên đó được cấu hình — KHÔNG
//!   phải lần chuyển đầu (bên đã chạy trước khi cài bản này, hay trước lần chụp đầu của khách, có lần chuyển sớm hơn:
//!   `baseline`); khách khai `first_transfer_at` thì hạn tính từ đó. `changed_at` là mốc cập nhật; lần chụp đầu không
//!   tính là đổi.
//! - **Hồ sơ** (`filings.rs`): khách ghi đã nộp (lần đầu, cập nhật — mẫu theo quy tắc); bản nháp phần Mẫu 09 core biết.
//! - **Job và doctor** (`checks.rs`) `compliance.cross_border`: bên nhận ở nước ngoài (hay chưa biết nước) chưa có hồ
//!   sơ, đổi sau lần nộp cuối, khai báo hết hiệu lực, nước khách khai khác nước module biết.

mod checks;
mod filings;
mod register;
mod relocation;

pub(crate) use checks::{CROSS_BORDER, CrossBorderProbe, SnapshotJob, TrackingProcessors};
pub(crate) use relocation::{PROCESSORS_TABLE, ProcessorsRelocation};

use autoxide_kernel::error::Error;
use autoxide_kernel::http::Schema;
use autoxide_kernel::privacy::data_kind;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::filing;

/// Job hằng ngày chụp sổ bên xử lý của mọi khách.
pub(crate) const PROCESSORS_SNAPSHOT: &str = "compliance.processors_snapshot";

/// Khoá quy tắc.
const RULE: &str = "privacy.cross_border";
const NOTE_MAX: usize = 2000;
const REFERENCE_MAX: usize = 200;
const FILING_KEYS_MAX: usize = 200;

/// Thân quy tắc `privacy.cross_border`.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct CrossBorderRule {
    /// Nước của khách theo vùng pháp lý (`VN`): bên nhận ở nước khác là chuyển ra nước ngoài.
    pub home_country: String,
    /// Hạn nộp hồ sơ, ngày kể từ lần chuyển đầu.
    pub filing_days: i64,
    /// Cập nhật định kỳ, tháng kể từ lần nộp đầu.
    pub update_months: i32,
    /// Ngoại lệ khách được nêu.
    #[serde(default)]
    pub exemptions: Vec<String>,
    /// Tên mẫu hồ sơ của vùng pháp lý (cho lời nhắc).
    #[serde(default)]
    pub forms: Forms,
}

/// Tên mẫu hồ sơ trong quy tắc (`Form 09`…); thiếu thì lời nhắc nói chung chung.
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct Forms {
    pub assessment: Option<String>,
    pub initial: Option<String>,
    pub update: Option<String>,
}

/// A party that receives the tenant's personal data, from the modules' configuration and the tenant's declaration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[schema(as = ComplianceProcessor)]
pub(crate) struct ProcessorView {
    /// `<module>.<name>`, e.g. `ai.text`.
    pub key: String,
    /// Who receives the data, e.g. `api.anthropic.com`.
    pub name: String,
    /// `ai`, `mail`, `sms`, `storage`, `payment`, `shipping`, `invoicing`, `webhook`, `tracking` or `other`.
    pub service: String,
    /// What the data is sent for, as the module states it; `null`: not stated.
    pub purpose: Option<String>,
    /// Kinds of personal data it receives, e.g. `email`, `free_text`.
    pub data: Vec<String>,
    /// Whose data, e.g. `customers`.
    pub subjects: Vec<String>,
    /// Country the module knows from the configuration (ISO 3166-1 alpha-2); `null`: not known.
    pub module_country: Option<String>,
    /// Country the tenant declared; replaces `module_country`.
    pub declared_country: Option<String>,
    /// The country used: `declared_country`, else `module_country`.
    pub country: Option<String>,
    /// Whether the data leaves the tenant's country (or the country is not known): a cross-border transfer.
    pub abroad: bool,
    /// The exception of the legal rule the tenant declared, e.g. `contract_logistics_payment`.
    pub exemption: Option<String>,
    pub note: Option<String>,
    /// Whether the tenant's declaration no longer applies in full (see `stale_reason`): declare again.
    pub declaration_stale: bool,
    /// `processor_changed` (the module now names another party or country than when the tenant declared: nothing
    /// of the declaration applies) or `exemption_not_allowed` (the legal rule in force no longer lists the declared
    /// exception: the exception does not apply); `null` when the declaration applies or there is none.
    pub stale_reason: Option<String>,
    /// When the register first saw it (the daily snapshot); `null`: not recorded yet. Not the first transfer.
    pub first_seen_at: Option<Timestamp>,
    /// When the first transfer happened, as the tenant declared; the filing is due from it or from when the register
    /// first saw the party abroad, whichever is earlier.
    pub first_transfer_at: Option<Timestamp>,
    /// Whether the declared first transfer is later than when the register first saw the party abroad: it does not
    /// explain the earlier transfers, so it neither moves the due date nor clears `first_transfer_unknown`.
    pub first_transfer_late: bool,
    /// Whether the first transfer is unknown: the register saw this party at the tenant's first snapshot, so data
    /// may have been sent long before and the filing may already be overdue. Declare `first_transfer_at` or record
    /// the filing.
    pub first_transfer_unknown: bool,
    /// Whether a recorded filing names it, made after its last change.
    pub filed: bool,
    /// When a filing that names it is due (abroad, not exempt, not filed); `null` otherwise, or before the first
    /// daily snapshot when the tenant declared no first transfer.
    pub filing_due_at: Option<Timestamp>,
    /// When the modules stopped sending data to it; set only for a party that stopped after data went abroad without
    /// a filing naming it — the duty to file stays.
    pub removed_at: Option<Timestamp>,
}

/// What a tenant declares about a processor.
#[derive(Debug, Clone, Default)]
pub(crate) struct Declaration {
    pub country: Option<String>,
    pub exemption: Option<String>,
    pub first_transfer_at: Option<Timestamp>,
    pub note: Option<String>,
}

/// A recorded submission of the transfer impact assessment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[schema(as = ComplianceTransferFiling)]
pub(crate) struct FilingView {
    pub id: Uuid,
    /// `initial` (first submission) or `update`.
    pub kind: String,
    pub submitted_at: Timestamp,
    /// Reference the authority gave, if any.
    pub reference: Option<String>,
    /// Processors the submission covers.
    pub processor_keys: Vec<String>,
    pub note: Option<String>,
    pub recorded_by: Option<Uuid>,
    pub created_at: Timestamp,
}

pub(crate) fn describe_filing(row: &filing::Model) -> FilingView {
    FilingView {
        id: row.id,
        kind: row.kind.clone(),
        submitted_at: row.submitted_at,
        reference: row.reference.clone(),
        processor_keys: serde_json::from_str(&row.processor_keys).unwrap_or_default(),
        note: row.note.clone(),
        recorded_by: row.recorded_by,
        created_at: row.created_at,
    }
}

/// A filing to record.
#[derive(Debug, Clone)]
pub(crate) struct NewFiling {
    pub kind: String,
    pub submitted_at: Timestamp,
    pub reference: Option<String>,
    /// `None`: every processor that needs a filing now.
    pub processor_keys: Option<Vec<String>>,
    pub note: Option<String>,
}

/// What core knows of Form 09 (report of the transfer impact assessment).
#[derive(Debug, Clone, Serialize, Schema)]
#[schema(as = ComplianceTransferAssessment)]
pub(crate) struct TransferAssessment {
    /// Name of the tenant (the party that transfers).
    pub controller: String,
    /// Country of the tenant's legal rules; `null` when they set no cross-border rule.
    pub home_country: Option<String>,
    /// Form 09 part II.1: which kinds of transfer happen — `foreign_cloud` (storage on a foreign provider's cloud,
    /// 1.2), `foreign_platform` (processing on a platform abroad, 1.3).
    pub cases: Vec<String>,
    /// Purposes of the transfers, as the modules state them.
    pub purposes: Vec<String>,
    /// Form 09 part II.3: kinds of basic personal data sent abroad.
    pub basic_data: Vec<String>,
    /// Form 09 part II.3: kinds of sensitive personal data sent abroad (Decree 356/2025/ND-CP Article 4).
    pub sensitive_data: Vec<String>,
    /// Groups of data subjects concerned.
    pub subjects: Vec<String>,
    /// Form 09 part B.II: the parties abroad that receive data, not exempt.
    pub recipients: Vec<ProcessorView>,
    /// Earliest due date among recipients without a filing; `null`: nothing due (or not known yet).
    pub filing_due_at: Option<Timestamp>,
    /// Whether a recipient's first transfer is unknown (seen at the tenant's first snapshot): the filing may
    /// already be overdue.
    pub first_transfer_unknown: bool,
    pub last_filing: Option<FilingView>,
    /// Legal basis of the rule used.
    pub legal_basis: Option<String>,
    pub generated_at: Timestamp,
    /// Reminder that a legal professional should review it.
    pub disclaimer: String,
}

pub(crate) fn processor_not_found(key: &str) -> Error {
    Error::not_found(
        "compliance.processor_not_found",
        "No module sends this tenant's personal data to `{key}` now; see `GET /api/v1/compliance/processors`.",
    )
    .with_param("key", key)
}

fn filing_not_found() -> Error {
    Error::not_found("compliance.transfer_filing_not_found", "There is no such filing.")
}

/// Dữ liệu nhạy cảm theo NĐ 356/2025/NĐ-CP Điều 4 khoản 1 trong các loại module khai.
fn sensitive(kind: &str) -> bool {
    [data_kind::ONLINE_ACTIVITY, data_kind::PAYMENT].contains(&kind)
}
