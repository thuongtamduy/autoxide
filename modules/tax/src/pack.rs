//! Gói dữ liệu thuế (đặc tả 36 "Engine thuế"): thuế suất, khấu trừ thay, quy tắc có ngày hiệu lực —
//! luật đổi thì nhập gói mới, không sửa code. Gói "vn" đi kèm (`packs/vn.json`).
//!
//! Nhập: `autoxide task tax.import_pack [path=<file>]`, `POST /api/v1/tax/packs`, hay job hằng giờ tự
//! nhập gói đi kèm khi nó mới hơn bản trong database. Chỉ nhận `version` lớn hơn bản đang có
//! (`tax.pack_outdated`); cùng nội dung (SHA-256) đã nhập thì không đổi gì. Một gói thay hẳn dữ liệu
//! của các vùng thuế nó nêu, trong một transaction.

use autoxide_kernel::time::Date;
use std::collections::BTreeSet;
use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::money::Money;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::unstable::decimal::{Decimal, parse, to_column};
use autoxide_kernel::unstable::task::{Task, TaskArgs, TaskArgument, TaskRun};
use serde::Deserialize;
use uuid::Uuid;

use crate::engine::Basis;
use crate::entity::{Category, Jurisdiction, Pack as PackRow, Rate, Rule, Withholding};
use crate::events;
use crate::service::{TaxService, now};

mod lengths;

/// Gói đi kèm.
pub(crate) const BUNDLED_VN: &str = include_str!("../packs/vn.json");

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Pack {
    pub code: String,
    pub version: i64,
    pub checked_on: String,
    pub source_note: String,
    pub jurisdictions: Vec<PackJurisdiction>,
    pub categories: Vec<PackCategory>,
    pub rates: Vec<PackRate>,
    #[serde(default)]
    pub withholding_rates: Vec<PackWithholding>,
    #[serde(default)]
    pub rules: Vec<PackRule>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PackJurisdiction {
    pub code: String,
    pub name: String,
    pub default_currency: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PackCategory {
    pub jurisdiction: String,
    pub code: String,
    pub name_en: String,
    pub name_vi: String,
    pub tax_kind: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PackRate {
    pub jurisdiction: String,
    pub category_code: String,
    pub tax_kind: String,
    pub basis: String,
    pub rate_percent: String,
    #[serde(default)]
    pub per_unit: Option<Money>,
    pub stage: i32,
    pub effective_from: String,
    pub effective_to: Option<String>,
    pub legal_basis: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PackWithholding {
    pub jurisdiction: String,
    pub payer_kind: String,
    pub payee_regime: String,
    pub business_line: String,
    pub tax_kind: String,
    pub rate_percent: String,
    #[serde(default)]
    pub threshold: Option<Money>,
    pub effective_from: String,
    pub effective_to: Option<String>,
    pub legal_basis: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PackRule {
    pub jurisdiction: String,
    pub code: String,
    pub value: serde_json::Value,
    pub effective_from: String,
    pub effective_to: Option<String>,
    pub legal_basis: String,
}

pub(crate) fn pack_invalid(reason: impl Into<String>) -> Error {
    Error::new(ErrorKind::Validation, "tax.pack_invalid", "The tax data pack is invalid: {reason}.")
        .with_param("reason", reason.into())
}

fn outdated(code: &str, current: i64) -> Error {
    Error::new(
        ErrorKind::Conflict,
        "tax.pack_outdated",
        "Pack `{code}` version {current} is already imported; only a higher version is accepted.",
    )
    .with_param("code", code)
    .with_param("current", current)
}

fn date(text: &str) -> Option<Date> {
    Date::parse_from_str(text, "%Y-%m-%d").ok()
}

/// Trần thuế suất trong gói (phần trăm). Thuế suất cao nhất trong luật đang biết là vài trăm phần trăm
/// (TTĐB); một con số lớn vô lý là lỗi nhập liệu và làm tràn số khi tính.
const MAX_RATE_PERCENT: i64 = 1_000;

fn rate_in_range(rate: Decimal) -> bool {
    !rate.is_sign_negative() && rate <= Decimal::from(MAX_RATE_PERCENT)
}

/// Đọc và kiểm một gói; báo mọi chỗ sai một lần (tối đa 20).
pub(crate) fn parse_pack(text: &str) -> Result<Pack, Error> {
    let pack: Pack =
        serde_json::from_str(text).map_err(|error| pack_invalid(format!("not a pack: {error}")))?;
    let mut problems: Vec<String> = Vec::new();
    if pack.code.is_empty() || pack.code.len() > 32 {
        problems.push("`code` must be 1 to 32 characters".to_owned());
    }
    if pack.version < 1 {
        problems.push("`version` must be at least 1".to_owned());
    }
    lengths::problems(&pack, &mut problems);
    let jurisdictions: BTreeSet<&str> =
        pack.jurisdictions.iter().map(|found| found.code.as_str()).collect();
    for found in &pack.jurisdictions {
        if autoxide_kernel::money::Currency::parse(&found.default_currency).is_err() {
            problems.push(format!("jurisdiction {}: unknown currency", found.code));
        }
    }
    let mut categories = BTreeSet::new();
    for found in &pack.categories {
        if !jurisdictions.contains(found.jurisdiction.as_str()) {
            problems.push(format!("category {}: unknown jurisdiction", found.code));
        }
        if !categories.insert((found.jurisdiction.as_str(), found.code.as_str())) {
            problems.push(format!("category {}: listed twice", found.code));
        }
    }
    let window = |from: &str, to: Option<&str>, what: &str, problems: &mut Vec<String>| match (
        date(from),
        to.map(date),
    ) {
        (Some(from), Some(Some(to))) if to <= from => {
            problems.push(format!("{what}: `effective_to` must be after `effective_from`"));
        }
        (None, _) | (_, Some(None)) => {
            problems.push(format!("{what}: dates must be `YYYY-MM-DD`"));
        }
        _ => {}
    };
    for (index, found) in pack.rates.iter().enumerate() {
        let what = format!("rate {index} ({})", found.category_code);
        if !categories.contains(&(found.jurisdiction.as_str(), found.category_code.as_str())) {
            problems.push(format!("{what}: unknown category"));
        }
        let basis = Basis::parse(&found.basis);
        match basis {
            None => problems.push(format!("{what}: `basis` must be percent, per_unit or exempt")),
            Some(Basis::PerUnit) if found.per_unit.is_none() => {
                problems.push(format!("{what}: a per-unit rate needs `per_unit`"));
            }
            _ => {}
        }
        // Thuế theo đơn vị âm sẽ làm giá chưa thuế lớn hơn giá đã gồm thuế — không có ở luật nào.
        if found.per_unit.is_some_and(Money::is_negative) {
            problems.push(format!("{what}: `per_unit` must not be negative"));
        }
        if !parse(&found.rate_percent).is_ok_and(rate_in_range) {
            problems.push(format!(
                "{what}: `rate_percent` must be a decimal string from 0 to {MAX_RATE_PERCENT}"
            ));
        }
        window(&found.effective_from, found.effective_to.as_deref(), &what, &mut problems);
    }
    // Hai thuế suất cùng nhóm, cùng tầng không được chồng ngày.
    for (a_index, a) in pack.rates.iter().enumerate() {
        for b in pack.rates.iter().skip(a_index + 1) {
            if a.jurisdiction == b.jurisdiction
                && a.category_code == b.category_code
                && a.stage == b.stage
            {
                let (a_to, b_to) = (a.effective_to.as_deref(), b.effective_to.as_deref());
                let a_before_b = a_to.is_some_and(|to| to <= b.effective_from.as_str());
                let b_before_a = b_to.is_some_and(|to| to <= a.effective_from.as_str());
                if !a_before_b && !b_before_a {
                    problems.push(format!(
                        "rates of {} (stage {}) overlap in time",
                        a.category_code, a.stage
                    ));
                }
            }
        }
    }
    for (index, found) in pack.withholding_rates.iter().enumerate() {
        let what = format!("withholding rate {index}");
        if !jurisdictions.contains(found.jurisdiction.as_str()) {
            problems.push(format!("{what}: unknown jurisdiction"));
        }
        // Khấu trừ thay là một phần của số tiền: không quá 100%.
        if !parse(&found.rate_percent)
            .is_ok_and(|rate| !rate.is_sign_negative() && rate <= Decimal::ONE_HUNDRED)
        {
            problems.push(format!("{what}: `rate_percent` must be a decimal string from 0 to 100"));
        }
        window(&found.effective_from, found.effective_to.as_deref(), &what, &mut problems);
    }
    for (index, found) in pack.rules.iter().enumerate() {
        let what = format!("rule {index} ({})", found.code);
        if !jurisdictions.contains(found.jurisdiction.as_str()) {
            problems.push(format!("{what}: unknown jurisdiction"));
        }
        if found.code == crate::service::TIME_ZONE_RULE
            && found.value["time_zone"]
                .as_str()
                .and_then(autoxide_kernel::time::TimeZone::get)
                .is_none()
        {
            problems.push(format!("{what}: `value.time_zone` must be an IANA time zone"));
        }
        if found.code == crate::service::CANCEL_RULE && !found.value["allowed"].is_boolean() {
            problems.push(format!("{what}: `value.allowed` must be true or false"));
        }
        if found.code == crate::service::REDUCTION_RULE {
            problems.extend(
                crate::service::reduction_problems(&found.value)
                    .into_iter()
                    .map(|problem| format!("{what}: {problem}")),
            );
        }
        if found.code == crate::service::NOT_DECLARED_RULE {
            not_declared_problems(found, &what, &categories, &pack.rates, &mut problems);
        }
        window(&found.effective_from, found.effective_to.as_deref(), &what, &mut problems);
    }
    if problems.is_empty() {
        return Ok(pack);
    }
    let fields = problems
        .into_iter()
        .take(20)
        .map(|problem| {
            FieldError::new("pack", "invalid", "{problem}").with_param("problem", problem)
        })
        .collect();
    Err(Error::validation(fields))
}

/// Kiểm giá trị của quy tắc `vat.not_declared`: đúng dạng, nhóm thuế có trong gói, chế độ người bán và loại người mua
/// là tên đã biết — tên gõ sai làm quy tắc lặng lẽ không bao giờ khớp.
fn not_declared_problems(
    found: &PackRule,
    what: &str,
    categories: &BTreeSet<(&str, &str)>,
    rates: &[PackRate],
    problems: &mut Vec<String>,
) {
    let value: crate::service::NotDeclaredRule = match serde_json::from_value(found.value.clone()) {
        Ok(value) => value,
        Err(_) => {
            problems.push(format!(
                "{what}: `value` must be {{\"tax_kind\", \"categories\", \"seller_regimes\", \"buyer_kinds\"}}"
            ));
            return;
        }
    };
    if value.categories.is_empty()
        || value.seller_regimes.is_empty()
        || value.buyer_kinds.is_empty()
    {
        problems.push(format!(
            "{what}: `categories`, `seller_regimes` and `buyer_kinds` must not be empty"
        ));
    }
    for category in &value.categories {
        if !categories.contains(&(found.jurisdiction.as_str(), category.as_str())) {
            problems.push(format!("{what}: unknown category {category}"));
        }
    }
    // Quy tắc đổi thuế `tax_kind` của dòng: thuế suất của nhóm phải có tầng thuế đó, không thì quy tắc không làm gì.
    for category in &value.categories {
        let has_kind = rates.iter().any(|rate| {
            rate.jurisdiction == found.jurisdiction
                && rate.category_code == *category
                && rate.tax_kind == value.tax_kind
        });
        if categories.contains(&(found.jurisdiction.as_str(), category.as_str())) && !has_kind {
            problems.push(format!("{what}: category {category} has no {} rate", value.tax_kind));
        }
    }
    for regime in &value.seller_regimes {
        if !crate::service::REGIMES.contains(&regime.as_str()) {
            problems.push(format!("{what}: unknown seller regime {regime}"));
        }
    }
    for kind in &value.buyer_kinds {
        if crate::api::BuyerKind::parse(kind).is_none() {
            problems.push(format!("{what}: unknown buyer kind {kind}"));
        }
    }
}

/// Kết quả một lần nhập.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Imported {
    pub pack_id: Uuid,
    /// `false`: gói này đã nhập trước đó.
    pub changed: bool,
    pub rates: usize,
}

impl TaxService {
    /// Gói mới nhất đã nhập của mã `code`.
    pub(crate) async fn latest_pack(&self, code: &str) -> Result<Option<PackRow>, Error> {
        self.control
            .read()
            .find::<PackRow>()
            .filter(PackRow::CODE.eq(code.to_owned()))
            .order_desc(PackRow::VERSION)
            .one()
            .await
    }

    /// Gói đã nhập, theo thứ tự nhập (ID sinh lúc nhập; bản cao hơn luôn nhập sau bản thấp), keyset
    /// theo khoá chính.
    pub(crate) async fn packs(&self, page: &PageRequest) -> Result<Page<PackRow>, Error> {
        self.control.read().find::<PackRow>().page(PackRow::ID, page).await
    }

    /// Nhập gói (đã đọc dạng chữ). Cùng nội dung đã nhập: không đổi gì.
    pub(crate) async fn import_pack(&self, actor: Actor, text: &str) -> Result<Imported, Error> {
        let parsed = parse_pack(text)?;
        // SHA-256 của dạng JSON chuẩn hoá: cùng gói qua file hay qua API là cùng một gói.
        let canonical: serde_json::Value =
            serde_json::from_str(text).map_err(|error| pack_invalid(error.to_string()))?;
        let sha = autoxide_kernel::secret::sha256(&canonical.to_string());
        if let Some(current) = self.latest_pack(&parsed.code).await? {
            if current.content_sha256 == sha {
                return Ok(Imported { pack_id: current.id, changed: false, rates: 0 });
            }
            if parsed.version <= current.version {
                return Err(outdated(&parsed.code, current.version));
            }
        }
        let version = parsed.version;
        let codes: Vec<String> =
            parsed.jurisdictions.iter().map(|found| found.code.clone()).collect();
        let transaction = self.control.begin_write().await?;
        // Gói thay hẳn dữ liệu của các vùng thuế nó nêu.
        transaction.delete::<Rate>().filter(Rate::JURISDICTION.is_in(codes.clone())).exec().await?;
        transaction
            .delete::<Withholding>()
            .filter(Withholding::JURISDICTION.is_in(codes.clone()))
            .exec()
            .await?;
        transaction.delete::<Rule>().filter(Rule::JURISDICTION.is_in(codes.clone())).exec().await?;
        transaction
            .delete::<Category>()
            .filter(Category::JURISDICTION.is_in(codes.clone()))
            .exec()
            .await?;
        transaction.delete::<Jurisdiction>().filter(Jurisdiction::CODE.is_in(codes)).exec().await?;
        for found in &parsed.jurisdictions {
            transaction
                .insert(Jurisdiction {
                    code: found.code.clone(),
                    name: found.name.clone(),
                    default_currency: found.default_currency.clone(),
                    pack_code: parsed.code.clone(),
                    pack_version: version,
                })
                .exec()
                .await?;
        }
        for found in &parsed.categories {
            transaction
                .insert(Category {
                    id: Uuid::now_v7(),
                    jurisdiction: found.jurisdiction.clone(),
                    code: found.code.clone(),
                    name_en: found.name_en.clone(),
                    name_vi: found.name_vi.clone(),
                    tax_kind: found.tax_kind.clone(),
                    pack_version: version,
                })
                .exec()
                .await?;
        }
        for found in &parsed.rates {
            transaction
                .insert(Rate {
                    id: Uuid::now_v7(),
                    jurisdiction: found.jurisdiction.clone(),
                    category_code: found.category_code.clone(),
                    tax_kind: found.tax_kind.clone(),
                    basis: found.basis.clone(),
                    rate_percent: to_column(parse(&found.rate_percent)?),
                    per_unit_minor: found.per_unit.map(Money::minor),
                    per_unit_currency: found.per_unit.map(|unit| unit.currency().code().to_owned()),
                    stage: found.stage,
                    effective_from: found.effective_from.clone(),
                    effective_to: found.effective_to.clone(),
                    legal_basis: found.legal_basis.clone(),
                    pack_version: version,
                })
                .exec()
                .await?;
        }
        for found in &parsed.withholding_rates {
            transaction
                .insert(Withholding {
                    id: Uuid::now_v7(),
                    jurisdiction: found.jurisdiction.clone(),
                    payer_kind: found.payer_kind.clone(),
                    payee_regime: found.payee_regime.clone(),
                    business_line: found.business_line.clone(),
                    tax_kind: found.tax_kind.clone(),
                    rate_percent: to_column(parse(&found.rate_percent)?),
                    threshold_minor: found.threshold.map(Money::minor),
                    threshold_currency: found
                        .threshold
                        .map(|limit| limit.currency().code().to_owned()),
                    effective_from: found.effective_from.clone(),
                    effective_to: found.effective_to.clone(),
                    legal_basis: found.legal_basis.clone(),
                    pack_version: version,
                })
                .exec()
                .await?;
        }
        for found in &parsed.rules {
            transaction
                .insert(Rule {
                    id: Uuid::now_v7(),
                    jurisdiction: found.jurisdiction.clone(),
                    code: found.code.clone(),
                    value: found.value.to_string(),
                    effective_from: found.effective_from.clone(),
                    effective_to: found.effective_to.clone(),
                    legal_basis: found.legal_basis.clone(),
                    pack_version: version,
                })
                .exec()
                .await?;
        }
        let id = Uuid::now_v7();
        transaction
            .insert(PackRow {
                id,
                code: parsed.code.clone(),
                version,
                checked_on: parsed.checked_on.clone(),
                source_note: parsed.source_note.clone(),
                content_sha256: sha,
                imported_by: actor.user_id,
                imported_at: now(),
            })
            .exec()
            .await?;
        let platform = self.tenants.platform_tenant(&crate::service::PLATFORM_PACK_EVENT)?;
        let event =
            events::PackImported { code: parsed.code.clone(), version, rates: parsed.rates.len() };
        self.outbox
            .record(
                &transaction,
                &platform,
                actor,
                Some(format!("tax.pack:{}", parsed.code)),
                &event,
            )
            .await?;
        transaction.commit().await?;
        self.tables.clear();
        tracing::info!(code = %parsed.code, version, "tax data pack imported");
        Ok(Imported { pack_id: id, changed: true, rates: parsed.rates.len() })
    }

    /// Nhập gói đi kèm khi nó mới hơn bản trong database (job hằng giờ; chạy lại vô hại).
    pub(crate) async fn import_bundled(&self) -> Result<bool, Error> {
        let bundled = parse_pack(BUNDLED_VN)?;
        let newer = match self.latest_pack(&bundled.code).await? {
            Some(current) => current.version < bundled.version,
            None => true,
        };
        if !newer {
            return Ok(false);
        }
        match self.import_pack(Actor::system(), BUNDLED_VN).await {
            Ok(imported) => Ok(imported.changed),
            // Máy chủ khác vừa nhập cùng lúc.
            Err(error) if error.code() == "tax.pack_outdated" => Ok(false),
            Err(error) => Err(error),
        }
    }
}

/// `autoxide task tax.import_pack [path=<file>]`.
pub(crate) fn task(service: Arc<TaxService>) -> Task {
    Task::new(
        "import_pack",
        "Import a tax data pack (rates, withholding rates and rules with their effective dates). \
         Importing the same pack again changes nothing; only a higher version than the one \
         imported is accepted.",
        Arc::new(ImportTask(service)),
    )
    .argument(TaskArgument::optional(
        "path",
        "JSON file of the pack. Omit to import the pack shipped with the server (Vietnam).",
    ))
}

struct ImportTask(Arc<TaxService>);

#[autoxide_kernel::async_trait]
impl TaskRun for ImportTask {
    async fn run(&self, args: &TaskArgs) -> Result<String, Error> {
        let text = match args.get("path") {
            Some(path) => std::fs::read_to_string(path).map_err(|error| {
                Error::bad_request("tax.pack_unreadable", "Cannot read `{file}`: {reason}.")
                    .with_param("file", path)
                    .with_param("reason", error.to_string())
            })?,
            None => BUNDLED_VN.to_owned(),
        };
        let imported = self.0.import_pack(Actor::system(), &text).await?;
        let parsed = parse_pack(&text)?;
        Ok(if imported.changed {
            format!(
                "Imported tax pack `{}` version {} ({} rates).",
                parsed.code, parsed.version, imported.rates
            )
        } else {
            format!("Tax pack `{}` version {} is already imported.", parsed.code, parsed.version)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goi_vn_hop_le() {
        let pack = parse_pack(BUNDLED_VN).unwrap();
        assert_eq!(pack.code, "vn");
        assert!(pack.rates.iter().any(|rate| rate.category_code == "vat.standard_reducible"));
    }

    #[test]
    fn goi_sai_bao_moi_cho_mot_lan() {
        let text = r#"{"code": "x", "version": 1, "checked_on": "2026-01-01", "source_note": "",
            "jurisdictions": [{"code": "XX", "name": "X", "default_currency": "VND"}],
            "categories": [{"jurisdiction": "XX", "code": "vat.a", "name_en": "a", "name_vi": "a", "tax_kind": "vat"}],
            "rates": [
              {"jurisdiction": "XX", "category_code": "vat.a", "tax_kind": "vat", "basis": "percent", "rate_percent": "10", "stage": 2, "effective_from": "2026-01-01", "effective_to": null, "legal_basis": ""},
              {"jurisdiction": "XX", "category_code": "vat.a", "tax_kind": "vat", "basis": "percent", "rate_percent": "8", "stage": 2, "effective_from": "2026-06-01", "effective_to": null, "legal_basis": ""},
              {"jurisdiction": "XX", "category_code": "vat.b", "tax_kind": "vat", "basis": "nope", "rate_percent": "-1", "stage": 2, "effective_from": "2026-13-01", "effective_to": null, "legal_basis": ""}
            ]}"#;
        let error = parse_pack(text).unwrap_err();
        assert_eq!(error.code(), "validation_failed");
        assert!(error.fields().len() >= 4, "{:?}", error.fields());
    }

    #[test]
    fn goi_tu_choi_quy_tac_mui_gio_va_huy_hoa_don_sai_dang() {
        let text = r#"{"code": "x", "version": 1, "checked_on": "2026-01-01", "source_note": "",
            "jurisdictions": [{"code": "XX", "name": "X", "default_currency": "VND"}],
            "categories": [], "rates": [],
            "rules": [
              {"jurisdiction": "XX", "code": "einvoice.cancel_after_submission", "value": {"allowed": "no"}, "effective_from": "2026-01-01", "effective_to": null, "legal_basis": ""},
              {"jurisdiction": "XX", "code": "tax_date.time_zone", "value": {"time_zone": "Mars/Base"}, "effective_from": "2026-01-01", "effective_to": null, "legal_basis": ""}
            ]}"#;
        let error = parse_pack(text).unwrap_err();
        let messages: Vec<&str> =
            error.fields().iter().map(|field| field.message.as_str()).collect();
        assert!(
            messages
                .iter()
                .any(|message| message.contains("`value.allowed` must be true or false")),
            "{messages:?}"
        );
        assert!(messages.iter().any(|message| message.contains("IANA time zone")), "{messages:?}");
    }

    #[test]
    fn goi_tu_choi_thue_theo_don_vi_am_va_thue_suat_qua_tran() {
        let text = r#"{"code": "x", "version": 1, "checked_on": "2026-01-01", "source_note": "",
            "jurisdictions": [{"code": "XX", "name": "X", "default_currency": "VND"}],
            "categories": [{"jurisdiction": "XX", "code": "a", "name_en": "a", "name_vi": "a", "tax_kind": "env"}],
            "rates": [
              {"jurisdiction": "XX", "category_code": "a", "tax_kind": "env", "basis": "per_unit", "rate_percent": "0", "per_unit": {"amount": "-5", "currency": "VND"}, "stage": 0, "effective_from": "2026-01-01", "effective_to": null, "legal_basis": ""},
              {"jurisdiction": "XX", "category_code": "a", "tax_kind": "excise", "basis": "percent", "rate_percent": "240000000000000000000", "stage": 1, "effective_from": "2026-01-01", "effective_to": null, "legal_basis": ""}
            ]}"#;
        let error = parse_pack(text).unwrap_err();
        let messages: Vec<&str> =
            error.fields().iter().map(|field| field.message.as_str()).collect();
        assert!(
            messages.iter().any(|message| message.contains("`per_unit` must not be negative")),
            "{messages:?}"
        );
        assert!(messages.iter().any(|message| message.contains("from 0 to 1000")), "{messages:?}");
    }

    /// Gói tối thiểu hợp lệ (một vùng `XX`, một nhóm `a`), `edit` sửa trên JSON trước khi đọc. Trả các lỗi đọc được
    /// (rỗng khi gói hợp lệ).
    fn problems_of(edit: impl FnOnce(&mut serde_json::Value)) -> Vec<String> {
        let mut pack = serde_json::json!({
            "code": "x", "version": 1, "checked_on": "2026-01-01", "source_note": "",
            "jurisdictions": [{"code": "XX", "name": "X", "default_currency": "VND"},
                              {"code": "YY", "name": "Y", "default_currency": "VND"}],
            "categories": [{"jurisdiction": "XX", "code": "a", "name_en": "a", "name_vi": "a", "tax_kind": "vat"},
                           {"jurisdiction": "YY", "code": "a", "name_en": "a", "name_vi": "a", "tax_kind": "vat"}],
            "rates": [{"jurisdiction": "XX", "category_code": "a", "tax_kind": "vat", "basis": "percent",
                       "rate_percent": "10", "stage": 2, "effective_from": "2026-01-01", "effective_to": null,
                       "legal_basis": ""}],
            "withholding_rates": [{"jurisdiction": "XX", "payer_kind": "platform", "payee_regime": "household",
                                   "business_line": "goods", "tax_kind": "vat", "rate_percent": "1",
                                   "effective_from": "2026-01-01", "effective_to": null, "legal_basis": ""}],
        });
        edit(&mut pack);
        match parse_pack(&pack.to_string()) {
            Ok(_) => Vec::new(),
            Err(error) => {
                assert_eq!(error.code(), "validation_failed", "{error:?}");
                error.fields().iter().map(|field| field.message.clone()).collect()
            }
        }
    }

    fn rate(from: &str, to: Option<&str>) -> serde_json::Value {
        serde_json::json!({"jurisdiction": "XX", "category_code": "a", "tax_kind": "vat", "basis": "percent",
                           "rate_percent": "10", "stage": 2, "effective_from": from, "effective_to": to,
                           "legal_basis": ""})
    }

    fn has(problems: &[String], text: &str) -> bool {
        problems.iter().any(|problem| problem.contains(text))
    }

    #[test]
    fn goi_mau_hop_le() {
        assert_eq!(problems_of(|_| {}), Vec::<String>::new());
    }

    /// Biên của `code` (1–32 ký tự) và `version` (≥ 1).
    #[test]
    fn goi_kiem_bien_code_va_version() {
        let code = |value: &str| {
            let value = value.to_owned();
            problems_of(move |pack| pack["code"] = value.into())
        };
        assert!(has(&code(""), "`code` must be 1 to 32 characters"));
        assert!(code(&"c".repeat(32)).is_empty());
        assert!(has(&code(&"c".repeat(33)), "`code` must be 1 to 32 characters"));
        let version = |value: i64| problems_of(move |pack| pack["version"] = value.into());
        assert!(has(&version(0), "`version` must be at least 1"));
        assert!(has(&version(-3), "`version` must be at least 1"));
        assert!(version(1).is_empty());
        assert!(version(2).is_empty());
    }

    /// Khoảng hiệu lực: ngày sai dạng (cả `effective_to`), `effective_to` không sau `effective_from`.
    #[test]
    fn goi_kiem_khoang_hieu_luc() {
        let window = |from: &str, to: Option<&str>| {
            let found = rate(from, to);
            problems_of(move |pack| pack["rates"] = serde_json::json!([found]))
        };
        assert!(window("2026-01-01", Some("2026-01-02")).is_empty());
        assert!(has(&window("2026-01-01", Some("2026-01-01")), "`effective_to` must be after"));
        assert!(has(&window("2026-01-02", Some("2026-01-01")), "`effective_to` must be after"));
        assert!(has(&window("2026-13-01", None), "dates must be `YYYY-MM-DD`"));
        assert!(has(&window("2026-01-01", Some("2026-02-30")), "dates must be `YYYY-MM-DD`"));
        // Khấu trừ thay và quy tắc dùng cùng phép kiểm.
        let problems =
            problems_of(|pack| pack["withholding_rates"][0]["effective_to"] = "2025-12-31".into());
        assert!(has(&problems, "withholding rate 0: `effective_to` must be after"), "{problems:?}");
    }

    /// `basis` lạ; thuế theo đơn vị phải có `per_unit`, có thì hợp lệ.
    #[test]
    fn goi_kiem_cach_tinh() {
        let problems = problems_of(|pack| pack["rates"][0]["basis"] = "nope".into());
        assert!(has(&problems, "`basis` must be percent, per_unit or exempt"), "{problems:?}");
        let problems = problems_of(|pack| pack["rates"][0]["basis"] = "per_unit".into());
        assert!(has(&problems, "a per-unit rate needs `per_unit`"), "{problems:?}");
        let problems = problems_of(|pack| {
            pack["rates"][0]["basis"] = "per_unit".into();
            pack["rates"][0]["rate_percent"] = "0".into();
            pack["rates"][0]["per_unit"] = serde_json::json!({"amount": "2000", "currency": "VND"});
        });
        assert!(problems.is_empty(), "{problems:?}");
        assert!(problems_of(|pack| pack["rates"][0]["basis"] = "exempt".into()).is_empty());
    }

    /// Hai thuế suất cùng vùng, cùng nhóm, cùng tầng không chồng ngày; nối tiếp (ngày hết = ngày bắt đầu sau) thì
    /// được; khác vùng hay khác tầng thì không xét.
    #[test]
    fn goi_kiem_thue_suat_chong_ngay() {
        let rates = |found: Vec<serde_json::Value>| {
            problems_of(move |pack| pack["rates"] = serde_json::Value::Array(found))
        };
        let overlap = "rates of a (stage 2) overlap in time";
        assert!(has(&rates(vec![rate("2026-01-01", None), rate("2026-06-01", None)]), overlap));
        assert!(has(
            &rates(vec![rate("2026-01-01", Some("2026-07-01")), rate("2026-06-01", None)]),
            overlap
        ));
        assert!(has(
            &rates(vec![rate("2026-06-01", None), rate("2026-01-01", Some("2026-07-01"))]),
            overlap
        ));
        assert!(
            rates(vec![rate("2026-01-01", Some("2026-06-01")), rate("2026-06-01", None)])
                .is_empty()
        );
        assert!(
            rates(vec![rate("2026-06-01", None), rate("2026-01-01", Some("2026-06-01"))])
                .is_empty()
        );
        let mut other = rate("2026-01-01", None);
        other["jurisdiction"] = "YY".into();
        assert!(rates(vec![rate("2026-01-01", None), other]).is_empty());
        let mut later = rate("2026-01-01", None);
        later["stage"] = 3.into();
        assert!(rates(vec![rate("2026-01-01", None), later]).is_empty());
    }

    /// Khấu trừ thay: 0–100%.
    #[test]
    fn goi_kiem_ty_le_khau_tru_thay() {
        let withholding = |value: &str| {
            let value = value.to_owned();
            problems_of(move |pack| pack["withholding_rates"][0]["rate_percent"] = value.into())
        };
        let message = "`rate_percent` must be a decimal string from 0 to 100";
        assert!(withholding("0").is_empty());
        assert!(withholding("100").is_empty());
        assert!(has(&withholding("100.01"), message));
        assert!(has(&withholding("-1"), message));
        assert!(has(&withholding("abc"), message));
        let problems =
            problems_of(|pack| pack["withholding_rates"][0]["jurisdiction"] = "ZZ".into());
        assert!(has(&problems, "withholding rate 0: unknown jurisdiction"), "{problems:?}");
    }

    /// Quy tắc `vat.not_declared`: dạng đúng thì nhận; tên nhóm thuế, chế độ người bán, loại người mua gõ sai hay danh
    /// sách rỗng bị báo — quy tắc như vậy lặng lẽ không bao giờ khớp.
    #[test]
    fn goi_kiem_quy_tac_khong_ke_khai() {
        let with = |value: serde_json::Value| {
            problems_of(|pack| {
                pack["rules"] = serde_json::json!([{"jurisdiction": "XX", "code": "vat.not_declared", "value": value,
                    "effective_from": "2026-01-01", "effective_to": null, "legal_basis": ""}]);
            })
        };
        let good = serde_json::json!({"tax_kind": "vat", "categories": ["a"], "seller_regimes": ["vat_credit"],
                                      "buyer_kinds": ["enterprise"]});
        assert!(with(good).is_empty());
        let problems = with(serde_json::json!({"tax_kind": "vat", "categories": ["b"],
            "seller_regimes": ["credit"], "buyer_kinds": ["company"]}));
        assert!(has(&problems, "unknown category b"), "{problems:?}");
        assert!(has(&problems, "unknown seller regime credit"), "{problems:?}");
        assert!(has(&problems, "unknown buyer kind company"), "{problems:?}");
        let problems = with(
            serde_json::json!({"tax_kind": "vat", "categories": [], "seller_regimes": ["vat_credit"],
            "buyer_kinds": ["enterprise"]}),
        );
        assert!(has(&problems, "must not be empty"), "{problems:?}");
        // Mỗi danh sách rỗng riêng lẻ cũng bị báo.
        let problems =
            with(serde_json::json!({"tax_kind": "vat", "categories": ["a"], "seller_regimes": [],
            "buyer_kinds": ["enterprise"]}));
        assert!(has(&problems, "must not be empty"), "{problems:?}");
        let problems = with(serde_json::json!({"tax_kind": "vat", "categories": ["a"],
            "seller_regimes": ["vat_credit"], "buyer_kinds": []}));
        assert!(has(&problems, "must not be empty"), "{problems:?}");
        let problems = with(serde_json::json!({"categories": ["a"]}));
        assert!(has(&problems, "`value` must be"), "{problems:?}");
        let problems = with(serde_json::json!({"tax_kind": "excise", "categories": ["a"],
            "seller_regimes": ["vat_credit"], "buyer_kinds": ["enterprise"]}));
        assert!(has(&problems, "category a has no excise rate"), "{problems:?}");
    }

    /// Tên loại người mua trong API và trong quy tắc của gói đọc ngược được; tên lạ thì không đoán.
    #[test]
    fn ten_loai_nguoi_mua_doc_lai_duoc() {
        use crate::api::BuyerKind;
        for kind in [BuyerKind::Consumer, BuyerKind::Business, BuyerKind::Enterprise] {
            assert_eq!(BuyerKind::parse(kind.as_str()), Some(kind), "{}", kind.as_str());
        }
        assert_eq!(BuyerKind::parse("company"), None);
    }

    /// Hồ sơ thuế đọc từ JSON thiếu `tax_resident` (bản cũ): mặc định là cư trú.
    #[test]
    fn ho_so_thieu_cu_tru_la_cu_tru() {
        let profile: crate::api::TaxProfile = serde_json::from_value(serde_json::json!({
            "org_id": uuid::Uuid::nil(), "jurisdiction": "VN", "tax_code": null, "regime": "vat_credit",
            "business_lines": [], "annual_revenue": null, "legal_name": null, "address": null
        }))
        .unwrap();
        assert!(profile.tax_resident);
    }
}
