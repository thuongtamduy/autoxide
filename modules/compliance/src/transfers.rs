//! Chuyển dữ liệu cá nhân ra nước ngoài (G22 mục 5; căn cứ ở `docs/DECISIONS.md` "Chuyển dữ liệu ra nước ngoài",
//! "Sổ bên xử lý"; do AI rà 08/12/2026):
//!
//! - **Sổ bên xử lý**: mọi module nộp `dyn DataProcessors` (kernel); `compliance` gộp theo khách, áp khai báo của
//!   khách (nước khi module không biết, ngoại lệ của luật), so với nước của quy tắc `privacy.cross_border`.
//! - **Bản chụp hằng ngày** (`compliance_processors`): `first_seen_at` là mốc hạn nộp hồ sơ (60 ngày kể từ lần chuyển
//!   đầu — core chỉ biết lần đầu thấy bên đó được cấu hình, sớm hơn hay bằng lần gửi thật, tức chặt hơn),
//!   `changed_at` là mốc cập nhật.
//! - **Hồ sơ**: khách ghi đã nộp (lần đầu Mẫu 01a / 01b, cập nhật Mẫu 03a / 03b); bản nháp phần Mẫu 09 core biết.
//! - **Doctor** `compliance.cross_border`: bên nhận ở nước ngoài (hay chưa biết nước) chưa có hồ sơ, hay đổi sau
//!   lần nộp cuối.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::http::Schema;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::pagination::{Page, PageRequest, page_of};
use autoxide_kernel::privacy::{DataProcessors, Processor, ProcessorService, data_kind};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::doctor::{Finding, Probe};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::entity::{declaration, filing, processor};
use crate::events;
use crate::permissions::{PRIVACY_MANAGE, PRIVACY_READ};
use crate::privacy::DISCLAIMER;
use crate::service::{ComplianceService, now};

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
    /// When the register first saw it (the daily snapshot); `null`: not recorded yet.
    pub first_seen_at: Option<Timestamp>,
    /// Whether a recorded filing names it, made after its last change.
    pub filed: bool,
    /// When a filing that names it is due (abroad, not exempt, not filed); `null` otherwise.
    pub filing_due_at: Option<Timestamp>,
}

/// What a tenant declares about a processor.
#[derive(Debug, Clone, Default)]
pub(crate) struct Declaration {
    pub country: Option<String>,
    pub exemption: Option<String>,
    pub note: Option<String>,
}

/// A recorded submission of the transfer impact assessment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[schema(as = ComplianceTransferFiling)]
pub(crate) struct FilingView {
    pub id: Uuid,
    /// `initial` (first submission, Form 01a / 01b) or `update` (Form 03a / 03b).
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
    /// Form 09 part II.3: kinds of basic personal data sent abroad.
    pub basic_data: Vec<String>,
    /// Form 09 part II.3: kinds of sensitive personal data sent abroad (Decree 356/2025/ND-CP Article 4).
    pub sensitive_data: Vec<String>,
    /// Groups of data subjects concerned.
    pub subjects: Vec<String>,
    /// Form 09 part B.II: the parties abroad that receive data, not exempt.
    pub recipients: Vec<ProcessorView>,
    /// Earliest due date among recipients without a filing; `null`: nothing due.
    pub filing_due_at: Option<Timestamp>,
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

impl ComplianceService {
    /// Quy tắc `privacy.cross_border` hiệu lực lúc `at` của khách; `None`: vùng pháp lý không có quy tắc này.
    pub(crate) async fn cross_border_rule(
        &self,
        tenant: &TenantContext,
        at: Timestamp,
    ) -> Result<Option<(CrossBorderRule, String)>, Error> {
        let Some(row) = self.rule_for(tenant, RULE, at).await? else {
            return Ok(None);
        };
        let rule: CrossBorderRule = serde_json::from_str(&row.body)
            .map_err(|error| Error::internal(format!("rule `{RULE}` is malformed: {error}")))?;
        Ok(Some((rule, row.legal_basis)))
    }

    /// Sổ bên xử lý hiện tại của khách: bên module khai bây giờ, kèm bản chụp, khai báo và hồ sơ đã ghi.
    pub(crate) async fn current_processors(
        &self,
        tenant: &TenantContext,
    ) -> Result<Vec<ProcessorView>, Error> {
        self.processors_view(tenant, false).await
    }

    /// Như [`Self::current_processors`]; `latest`: đọc bản vừa commit (`read_latest`) — cho kết quả trả sau một lần
    /// ghi, và dữ liệu dẫn tới một lần ghi (bản sao đọc có thể trễ).
    async fn processors_view(
        &self,
        tenant: &TenantContext,
        latest: bool,
    ) -> Result<Vec<ProcessorView>, Error> {
        let at = now();
        let live = self.processors.for_tenant(tenant).await?;
        let rule = self.cross_border_rule(tenant, at).await?.map(|(rule, _)| rule);
        // Hai kiểu handle khác nhau (`Read`, `Latest`): cùng ba câu đọc cho mỗi kiểu.
        macro_rules! stored {
            ($read:expr) => {{
                let read = $read;
                (
                    read.find::<processor::Model>().all().await?,
                    read.find::<declaration::Model>().all().await?,
                    read.find::<filing::Model>().order_asc(filing::Model::ID).all().await?,
                )
            }};
        }
        let (seen, declared, filings): (
            Vec<processor::Model>,
            Vec<declaration::Model>,
            Vec<filing::Model>,
        ) = if latest { stored!(tenant.db().read_latest()) } else { stored!(tenant.db().read()) };
        let seen: BTreeMap<String, processor::Model> =
            seen.into_iter().map(|row| (row.key.clone(), row)).collect();
        let declared: BTreeMap<String, declaration::Model> =
            declared.into_iter().map(|row| (row.key.clone(), row)).collect();
        Ok(live
            .into_iter()
            .map(|item| {
                let key = item.key.clone();
                view(item, seen.get(&key), declared.get(&key), &filings, rule.as_ref())
            })
            .collect())
    }

    pub(crate) async fn list_processors(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<ProcessorView>, Error> {
        principal.require(&PRIVACY_READ)?;
        // Một trang (`page_of`): danh sách đến từ cấu hình của module lúc này, không phải một bảng; vài chục mục.
        page_of(self.current_processors(tenant).await?, |item| item.key.clone(), page)
    }

    /// Khách khai nước / ngoại lệ cho một bên xử lý đang có.
    pub(crate) async fn declare_processor(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        key: &str,
        input: Declaration,
    ) -> Result<ProcessorView, Error> {
        principal.require(&PRIVACY_MANAGE)?;
        let at = now();
        let rule = self.cross_border_rule(tenant, at).await?.map(|(rule, _)| rule);
        let mut problems = Vec::new();
        let country = match input.country.as_deref().map(str::trim).filter(|raw| !raw.is_empty()) {
            None => None,
            Some(raw) => match autoxide_kernel::unstable::tenancy::parse_country(raw, "country") {
                Ok(code) => Some(code),
                Err(_) => {
                    problems.push(FieldError::new(
                        "country",
                        "invalid",
                        "must be a two-letter ISO 3166-1 country code, like `VN`",
                    ));
                    None
                }
            },
        };
        let exemption = input.exemption.clone().filter(|value| !value.trim().is_empty());
        if let Some(exemption) = &exemption {
            let allowed = rule.as_ref().map(|rule| rule.exemptions.clone()).unwrap_or_default();
            if !allowed.contains(exemption) {
                problems.push(
                    FieldError::new(
                        "exemption",
                        "invalid",
                        "must be one of the exceptions of the legal rule `privacy.cross_border`: {allowed}",
                    )
                    .with_param("allowed", allowed.join(", ")),
                );
            }
        }
        let note = input.note.clone().filter(|value| !value.trim().is_empty());
        if note.as_ref().is_some_and(|note| note.chars().count() > NOTE_MAX) {
            problems.push(FieldError::new("note", "too_long", "must be at most 2000 characters"));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        if !self.processors.for_tenant(tenant).await?.iter().any(|item| item.key == key) {
            return Err(processor_not_found(key));
        }
        let row = declaration::Model {
            tenant_id: TenantKey::new(tenant.id()),
            key: key.to_owned(),
            country: country.clone(),
            exemption: exemption.clone(),
            note,
            updated_by: Some(principal.user_id()),
            updated_at: at,
        };
        let transaction = tenant.db().begin_write().await?;
        transaction
            .delete::<declaration::Model>()
            .filter(declaration::Model::KEY.eq(key.to_owned()))
            .exec()
            .await?;
        transaction.insert(row).exec().await?;
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                None,
                &events::ProcessorDeclared {
                    key: key.to_owned(),
                    country: country.clone(),
                    exemption: exemption.clone(),
                },
            )
            .await?;
        transaction.commit().await?;
        self.processors_view(tenant, true)
            .await?
            .into_iter()
            .find(|item| item.key == key)
            .ok_or_else(|| processor_not_found(key))
    }

    /// Chụp sổ bên xử lý của khách: thêm bên mới (`first_seen_at`), ghi đổi (`changed_at`), đánh dấu bên đã thôi.
    /// Gọi lại vô hại.
    pub(crate) async fn snapshot_processors(&self, tenant: &TenantContext) -> Result<(), Error> {
        // Hỏi module trước, ngoài transaction ghi (module có thể đọc database của nó).
        let live = self.processors.for_tenant(tenant).await?;
        let at = now();
        let transaction = tenant.db().begin_write().await?;
        let rows = transaction.find::<processor::Model>().all().await?;
        let known: BTreeMap<String, processor::Model> =
            rows.into_iter().map(|row| (row.key.clone(), row)).collect();
        for item in &live {
            let data = json!(item.data).to_string();
            let subjects = json!(item.subjects).to_string();
            let Some(row) = known.get(&item.key) else {
                // Lần chụp khác vừa thêm cùng bên (hai tiến trình): bỏ qua, lần sau tự khớp. `ON CONFLICT DO
                // NOTHING` thay vì bắt lỗi trùng khoá: trên Postgres một câu lỗi làm hỏng cả transaction.
                transaction
                    .insert(processor::Model {
                        id: Uuid::now_v7(),
                        tenant_id: TenantKey::new(tenant.id()),
                        key: item.key.clone(),
                        name: item.name.clone(),
                        service: item.service.as_str().to_owned(),
                        data,
                        subjects,
                        country: item.country.clone(),
                        first_seen_at: at,
                        changed_at: at,
                        last_seen_at: at,
                        removed_at: None,
                    })
                    .on_conflict_do_nothing([
                        processor::Model::TENANT_ID.key(),
                        processor::Model::KEY.key(),
                    ])
                    .exec()
                    .await?;
                continue;
            };
            let changed = row.name != item.name
                || row.service != item.service.as_str()
                || row.data != data
                || row.subjects != subjects
                || row.country != item.country
                || row.removed_at.is_some();
            let mut update = transaction
                .update::<processor::Model>()
                .set(processor::Model::LAST_SEEN_AT, at)
                .filter(processor::Model::ID.eq(row.id));
            if changed {
                update = update
                    .set(processor::Model::NAME, item.name.clone())
                    .set(processor::Model::SERVICE, item.service.as_str().to_owned())
                    .set(processor::Model::DATA, data)
                    .set(processor::Model::SUBJECTS, subjects)
                    .set(processor::Model::COUNTRY, item.country.clone())
                    .set(processor::Model::REMOVED_AT, None::<Timestamp>)
                    .set(processor::Model::CHANGED_AT, at);
            }
            update.exec().await?;
        }
        let live_keys: BTreeSet<&str> = live.iter().map(|item| item.key.as_str()).collect();
        for row in known.values().filter(|row| row.removed_at.is_none()) {
            if !live_keys.contains(row.key.as_str()) {
                transaction
                    .update::<processor::Model>()
                    .set(processor::Model::REMOVED_AT, Some(at))
                    .set(processor::Model::CHANGED_AT, at)
                    .filter(processor::Model::ID.eq(row.id))
                    .exec()
                    .await?;
            }
        }
        transaction.commit().await
    }

    pub(crate) async fn list_filings(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<FilingView>, Error> {
        principal.require(&PRIVACY_READ)?;
        let page = tenant.db().read().find::<filing::Model>().page(filing::Model::ID, page).await?;
        Ok(page.map(|row| describe_filing(&row)))
    }

    pub(crate) async fn filing(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<FilingView, Error> {
        principal.require(&PRIVACY_READ)?;
        let row = tenant
            .db()
            .read()
            .find::<filing::Model>()
            .filter(filing::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(filing_not_found)?;
        Ok(describe_filing(&row))
    }

    /// Ghi khách đã nộp hồ sơ (chỉ thêm). Không nêu bên nào: mọi bên đang cần hồ sơ.
    pub(crate) async fn record_filing(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewFiling,
    ) -> Result<FilingView, Error> {
        principal.require(&PRIVACY_MANAGE)?;
        let at = now();
        let mut problems = Vec::new();
        if !["initial", "update"].contains(&input.kind.as_str()) {
            problems.push(FieldError::new("kind", "invalid", "must be `initial` or `update`"));
        }
        if input.submitted_at > at {
            problems.push(FieldError::new(
                "submitted_at",
                "in_future",
                "must not be in the future",
            ));
        }
        let reference = input
            .reference
            .clone()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        if reference.as_ref().is_some_and(|value| value.chars().count() > REFERENCE_MAX) {
            problems.push(FieldError::new(
                "reference",
                "too_long",
                "must be at most 200 characters",
            ));
        }
        let note = input.note.clone().filter(|value| !value.trim().is_empty());
        if note.as_ref().is_some_and(|note| note.chars().count() > NOTE_MAX) {
            problems.push(FieldError::new("note", "too_long", "must be at most 2000 characters"));
        }
        if let Some(keys) = &input.processor_keys
            && (keys.is_empty()
                || keys.len() > FILING_KEYS_MAX
                || keys.iter().any(|key| key.is_empty() || key.len() > 100))
        {
            problems.push(FieldError::new(
                "processor_keys",
                "invalid",
                "must name 1 to 200 processors by key (at most 100 characters each)",
            ));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let keys: Vec<String> = match input.processor_keys {
            Some(keys) => keys.into_iter().collect::<BTreeSet<_>>().into_iter().collect(),
            None => self
                .processors_view(tenant, true)
                .await?
                .into_iter()
                .filter(|item| item.abroad && item.exemption.is_none())
                .map(|item| item.key)
                .collect(),
        };
        let row = filing::Model {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            kind: input.kind,
            submitted_at: input.submitted_at,
            reference,
            processor_keys: json!(keys).to_string(),
            note,
            recorded_by: Some(principal.user_id()),
            created_at: at,
        };
        let transaction = tenant.db().begin_write().await?;
        transaction.insert(row.clone()).exec().await?;
        let saved = transaction
            .find::<filing::Model>()
            .filter(filing::Model::ID.eq(row.id))
            .one()
            .await?
            .ok_or_else(|| Error::internal("a transfer filing vanished"))?;
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                Some(format!("compliance.transfer_filing:{}", saved.id)),
                &events::TransferFilingRecorded {
                    filing_id: saved.id,
                    kind: saved.kind.clone(),
                    submitted_at: saved.submitted_at,
                    processors: keys.len(),
                },
            )
            .await?;
        transaction.commit().await?;
        Ok(describe_filing(&saved))
    }

    /// Bản nháp phần Mẫu 09 core biết (NĐ 356/2025/NĐ-CP Điều 18, Phụ lục): không AI, từ cấu hình.
    pub(crate) async fn transfer_assessment(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<TransferAssessment, Error> {
        principal.require(&PRIVACY_READ)?;
        let rule = self.cross_border_rule(tenant, now()).await?;
        let recipients: Vec<ProcessorView> = self
            .current_processors(tenant)
            .await?
            .into_iter()
            .filter(|item| item.abroad && item.exemption.is_none())
            .collect();
        let mut cases = BTreeSet::new();
        let (mut basic, mut sensitive_kinds, mut subjects) =
            (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
        for item in &recipients {
            cases.insert(if item.service == ProcessorService::Storage.as_str() {
                "foreign_cloud"
            } else {
                "foreign_platform"
            });
            for kind in &item.data {
                if sensitive(kind) {
                    sensitive_kinds.insert(kind.clone());
                } else {
                    basic.insert(kind.clone());
                }
            }
            subjects.extend(item.subjects.iter().cloned());
        }
        let last_filing = tenant
            .db()
            .read()
            .find::<filing::Model>()
            .order_desc(filing::Model::ID)
            .one()
            .await?
            .map(|row| describe_filing(&row));
        Ok(TransferAssessment {
            controller: tenant.name().to_owned(),
            home_country: rule.as_ref().map(|(rule, _)| rule.home_country.clone()),
            cases: cases.into_iter().map(str::to_owned).collect(),
            basic_data: basic.into_iter().collect(),
            sensitive_data: sensitive_kinds.into_iter().collect(),
            subjects: subjects.into_iter().collect(),
            filing_due_at: recipients.iter().filter_map(|item| item.filing_due_at).min(),
            recipients,
            last_filing,
            legal_basis: rule.map(|(_, basis)| basis),
            generated_at: now(),
            disclaimer: DISCLAIMER.to_owned(),
        })
    }
}

/// Dòng sổ của một bên: nước dùng, có ra nước ngoài không, hạn hồ sơ.
fn view(
    item: Processor,
    seen: Option<&processor::Model>,
    declared: Option<&declaration::Model>,
    filings: &[filing::Model],
    rule: Option<&CrossBorderRule>,
) -> ProcessorView {
    let declared_country = declared.and_then(|row| row.country.clone());
    let country = declared_country.clone().or_else(|| item.country.clone());
    let exemption = declared.and_then(|row| row.exemption.clone());
    let abroad = rule.is_some_and(|rule| country.as_deref() != Some(rule.home_country.as_str()));
    // Hồ sơ "phủ" bên này: nêu khoá của nó, nộp sau lần đổi cuối (chưa có bản chụp: hồ sơ nào nêu nó cũng phủ).
    let changed_at = seen.map(|row| row.changed_at);
    let filed = filings.iter().any(|row| {
        changed_at.is_none_or(|changed| row.submitted_at >= changed)
            && serde_json::from_str::<Vec<String>>(&row.processor_keys)
                .is_ok_and(|keys| keys.contains(&item.key))
    });
    let filing_due_at = match rule {
        Some(rule) if abroad && exemption.is_none() && !filed => {
            due_at(rule, seen.map(|row| row.first_seen_at), changed_at, filings)
        }
        _ => None,
    };
    ProcessorView {
        key: item.key,
        name: item.name,
        service: item.service.as_str().to_owned(),
        data: item.data,
        subjects: item.subjects,
        module_country: item.country,
        declared_country,
        country,
        abroad,
        exemption,
        note: declared.and_then(|row| row.note.clone()),
        first_seen_at: seen.map(|row| row.first_seen_at),
        filed,
        filing_due_at,
    }
}

/// Hạn: chưa từng nộp → lần đầu thấy + `filing_days` (Luật 91/2025 Điều 20 khoản 2); đã nộp → mốc 6 tháng kế tiếp
/// kể từ lần nộp đầu, không sớm hơn lần đổi (NĐ 356/2025 Điều 20 khoản 1). Chưa có bản chụp: tính từ bây giờ.
fn due_at(
    rule: &CrossBorderRule,
    first_seen: Option<Timestamp>,
    changed_at: Option<Timestamp>,
    filings: &[filing::Model],
) -> Option<Timestamp> {
    let start = first_seen.unwrap_or_else(now);
    let Some(first_filing) = filings.iter().map(|row| row.submitted_at).min() else {
        return Some(
            start + autoxide_kernel::time::Duration::from_hours(24 * rule.filing_days.max(0)),
        );
    };
    let changed = changed_at.unwrap_or(start);
    let mut due = first_filing;
    // Tối đa 100 năm: dừng chắc chắn kể cả với dữ liệu lạ.
    for _ in 0..200 {
        if due >= changed {
            return Some(due);
        }
        due = due.checked_add_months(rule.update_months.max(1))?;
    }
    None
}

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
                    .country(recipient.country.as_deref()),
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
        for found in self.0.databases.residencies().await? {
            let result = match self.0.tenant(found.tenant).await {
                Ok(tenant) => self.0.snapshot_processors(&tenant).await,
                Err(error) => Err(error),
            };
            // Một khách lỗi không chặn khách khác; báo lỗi cuối cùng để job chạy lại.
            if let Err(error) = result {
                tracing::warn!(tenant = %found.tenant, error = %error, "processor register snapshot failed");
                failed = Some(error);
            }
        }
        failed.map_or(Ok(()), Err)
    }
}

/// `autoxide doctor`: khách gửi dữ liệu cá nhân ra nước ngoài mà chưa ghi hồ sơ, hay cần cập nhật.
pub(crate) struct CrossBorderProbe(pub Arc<ComplianceService>);

#[autoxide_kernel::async_trait]
impl Probe for CrossBorderProbe {
    async fn probe(&self) -> Finding {
        let all = match self.0.databases.residencies().await {
            Ok(all) => all,
            Err(error) => return Finding::failed(format!("cannot read the tenants: {error}")),
        };
        let mut problems = Vec::new();
        let mut unknown = false;
        for found in &all {
            let views = match self.0.tenant(found.tenant).await {
                Ok(tenant) => self.0.current_processors(&tenant).await,
                Err(error) => Err(error),
            };
            let views = match views {
                Ok(views) => views,
                Err(error) => {
                    return Finding::failed(format!(
                        "cannot read the processors of tenant {}: {error}",
                        found.tenant
                    ));
                }
            };
            let due: Vec<String> = views
                .iter()
                .filter(|item| item.filing_due_at.is_some())
                .map(|item| {
                    unknown |= item.country.is_none();
                    format!(
                        "{} ({}, due {})",
                        item.name,
                        item.country.as_deref().unwrap_or("country unknown"),
                        item.filing_due_at.map(|at| at.to_rfc3339()).unwrap_or_default()
                    )
                })
                .collect();
            if !due.is_empty() {
                problems.push(format!(
                    "tenant {} sends personal data abroad to {} without a recorded transfer impact assessment",
                    found.tenant,
                    due.join(", ")
                ));
            }
        }
        if problems.is_empty() {
            return Finding::ok(format!(
                "{} tenant(s); every recipient abroad is covered by a recorded filing, exempt, or none.",
                all.len()
            ));
        }
        let mut hint = "Sending personal data collected in Vietnam to a party abroad (an AI provider, a mail \
                        service, cloud storage) is a cross-border transfer: prepare the impact assessment (Form 09) \
                        and send it with Form 01a to the personal data protection agency of the Ministry of Public \
                        Security within 60 days of the first transfer, update it (Form 03a) when recipients change \
                        (Personal Data Protection Law 91/2025/QH15 Article 20, Decree 356/2025/ND-CP Articles 17-20). \
                        Draft: `GET /api/v1/compliance/transfer-assessment`; record the submission with \
                        `POST /api/v1/compliance/transfer-filings`; declare an exception with \
                        `PUT /api/v1/compliance/processors/{key}`."
            .to_owned();
        if unknown {
            hint.push_str(
                " A recipient's country is not known: set it in the server configuration (for example \
                 AUTOXIDE_AI_COUNTRY) or declare it with `PUT /api/v1/compliance/processors/{key}`.",
            );
        }
        Finding::warning(problems.join("; ")).with_hint(hint)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule() -> CrossBorderRule {
        CrossBorderRule {
            home_country: "VN".to_owned(),
            filing_days: 60,
            update_months: 6,
            exemptions: vec!["contract_logistics_payment".to_owned()],
        }
    }

    fn filed(at: Timestamp, keys: &[&str]) -> filing::Model {
        filing::Model {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(autoxide_kernel::tenancy::TenantId::from_uuid(Uuid::nil())),
            kind: "initial".to_owned(),
            submitted_at: at,
            reference: None,
            processor_keys: json!(keys).to_string(),
            note: None,
            recorded_by: None,
            created_at: at,
        }
    }

    #[test]
    fn han_lan_dau_60_ngay_cap_nhat_theo_moc_6_thang() {
        let first: Timestamp = "2026-03-01T00:00:00Z".parse().unwrap();
        let due = due_at(&rule(), Some(first), Some(first), &[]).unwrap();
        assert_eq!(due, "2026-04-30T00:00:00Z".parse::<Timestamp>().unwrap());
        // Đã nộp 01/4; bên đổi 15/7 → mốc kế tiếp 01/10.
        let filings = [filed("2026-04-01T00:00:00Z".parse().unwrap(), &["ai.text"])];
        let changed: Timestamp = "2026-07-15T00:00:00Z".parse().unwrap();
        let due = due_at(&rule(), Some(first), Some(changed), &filings).unwrap();
        assert_eq!(due, "2026-10-01T00:00:00Z".parse::<Timestamp>().unwrap());
    }

    #[test]
    fn nuoc_chua_biet_la_ra_nuoc_ngoai_va_ngoai_le_khong_den_han() {
        let item = Processor::new("ai.text", "api.example.com", ProcessorService::Ai);
        let found = view(item.clone(), None, None, &[], Some(&rule()));
        assert!(found.abroad && !found.filed && found.filing_due_at.is_some());
        let declared = declaration::Model {
            tenant_id: TenantKey::new(autoxide_kernel::tenancy::TenantId::from_uuid(Uuid::nil())),
            key: "ai.text".to_owned(),
            country: Some("VN".to_owned()),
            exemption: None,
            note: None,
            updated_by: None,
            updated_at: now(),
        };
        let local = view(item.clone(), None, Some(&declared), &[], Some(&rule()));
        assert!(!local.abroad && local.filing_due_at.is_none());
        let exempt = declaration::Model {
            country: None,
            exemption: Some("contract_logistics_payment".to_owned()),
            ..declared
        };
        let exempt = view(item.clone(), None, Some(&exempt), &[], Some(&rule()));
        assert!(exempt.abroad && exempt.filing_due_at.is_none());
        // Không có quy tắc cho vùng pháp lý: không bao giờ "ra nước ngoài".
        assert!(!view(item, None, None, &[], None).abroad);
    }
}
