//! Khấu trừ thay (sàn / đơn vị tiếp thị khấu trừ thuế của người bán): tỉ lệ theo ngày hiệu lực trong gói, cộng quy tắc
//! giảm có trần doanh thu năm ([`REDUCTION_RULE`]). Không chạm database — test riêng được.

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::unstable::decimal::{Decimal, Rounding, from_column};
use serde_json::json;

use super::Tables;
use super::rules::{in_force, rule_invalid};
use crate::api::{TaxComponent, WithholdingQuote, WithholdingReduction, WithholdingRequest};

/// Mã quy tắc trong gói thuế: giảm một phần thuế khấu trừ thay khi doanh thu năm của người nhận (trong phạm vi khấu
/// trừ của bên trả) không vượt trần. Giá trị: [`ReductionRule`]. Việt Nam: giảm 30% TNCN kỳ tính thuế 2026, 2027 cho
/// cá nhân kinh doanh cư trú doanh thu năm ≤ 10 tỷ (NQ 43/2026/QH16; NĐ 398/2026/NĐ-CP buộc tổ chức khấu trừ thay áp
/// dụng).
pub(crate) const REDUCTION_RULE: &str = "withholding.reduction";

/// Giá trị của quy tắc [`REDUCTION_RULE`].
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReductionRule {
    /// Thành phần bị giảm (`pit`).
    pub tax_kind: String,
    /// Phần trăm giảm, chuỗi thập phân trong (0, 100].
    pub percent: String,
    pub payer_kinds: Vec<String>,
    pub payee_regimes: Vec<String>,
    /// Chỉ người nhận cư trú được giảm.
    pub residents_only: bool,
    /// Trần doanh thu năm (gồm cả lần trả này), đơn vị nhỏ nhất của `currency`.
    pub annual_revenue_cap_minor: i64,
    pub currency: String,
}

/// Lỗi của giá trị quy tắc [`REDUCTION_RULE`] trong gói (rỗng: đúng). Gói hỏng thì từ chối khi nhập, không đợi lúc
/// tính.
pub(crate) fn reduction_problems(value: &serde_json::Value) -> Vec<String> {
    let rule: ReductionRule = match serde_json::from_value(value.clone()) {
        Ok(rule) => rule,
        Err(error) => return vec![format!("`value` is not a withholding reduction: {error}")],
    };
    let mut problems = Vec::new();
    if !rule
        .percent
        .parse::<Decimal>()
        .is_ok_and(|percent| percent > Decimal::ZERO && percent <= Decimal::ONE_HUNDRED)
    {
        problems.push("`value.percent` must be a decimal string above 0, at most 100".to_owned());
    }
    if rule.tax_kind.is_empty() || rule.payer_kinds.is_empty() || rule.payee_regimes.is_empty() {
        problems.push(
            "`value.tax_kind`, `payer_kinds` and `payee_regimes` must not be empty".to_owned(),
        );
    }
    if rule.annual_revenue_cap_minor <= 0 || Currency::parse(&rule.currency).is_err() {
        problems.push(
            "`value.annual_revenue_cap_minor` must be above 0 with a valid `currency`".to_owned(),
        );
    }
    problems
}

/// Thuế khấu trừ thay của `request` theo `tables`: thành phần đủ mức, cộng các mức giảm có điều kiện (trần doanh thu
/// năm) của quy tắc [`REDUCTION_RULE`] đang hiệu lực ngày `request.on`.
pub(super) fn compute(
    tables: &Tables,
    request: &WithholdingRequest,
) -> Result<WithholdingQuote, Error> {
    if !tables.jurisdictions.iter().any(|found| found.code == request.jurisdiction) {
        return Err(super::jurisdiction_unknown(&request.jurisdiction));
    }
    if request.amount.is_negative() {
        return Err(Error::validation(vec![FieldError::new(
            "amount",
            "range",
            "must not be negative",
        )]));
    }
    let day = request.on.format("%Y-%m-%d").to_string();
    let mut components = Vec::new();
    let mut used = Vec::new();
    let mut total = Money::zero(request.amount.currency());
    for found in tables.withholding.iter().filter(|found| {
        found.jurisdiction == request.jurisdiction
            && found.payer_kind == request.payer_kind
            && found.payee_regime == request.payee_regime
            && found.business_line == request.business_line
            && in_force(&found.effective_from, found.effective_to.as_deref(), &day)
    }) {
        // Dưới ngưỡng (nếu gói đặt) thì không khấu trừ.
        if let (Some(minor), Some(currency)) = (found.threshold_minor, &found.threshold_currency)
            && let Ok(threshold) = Money::from_columns(minor, currency)
            && threshold.currency() == request.amount.currency()
            && request.amount.minor() < threshold.minor()
        {
            continue;
        }
        let rate = from_column(&found.rate_percent)?;
        let amount = request.amount.apply_rate(rate / Decimal::new(100, 0), Rounding::HalfUp)?;
        total = total.checked_add(amount)?;
        used.push(json!({"rate_id": found.id, "tax_kind": found.tax_kind, "rate_percent": found.rate_percent, "legal_basis": found.legal_basis}));
        components.push(TaxComponent {
            tax_kind: found.tax_kind.clone(),
            rate_percent: found.rate_percent.clone(),
            exempt: false,
            not_declared: false,
            amount,
        });
    }
    components.sort_by(|a, b| a.tax_kind.cmp(&b.tax_kind));
    let mut reductions = Vec::new();
    let mut applied = Vec::new();
    for rule in tables.rules.iter().filter(|rule| {
        rule.jurisdiction == request.jurisdiction
            && rule.code == REDUCTION_RULE
            && in_force(&rule.effective_from, rule.effective_to.as_deref(), &day)
    }) {
        let value: ReductionRule =
            serde_json::from_str(&rule.value).map_err(|error| rule_invalid(&rule.code, error))?;
        if !value.payer_kinds.contains(&request.payer_kind)
            || !value.payee_regimes.contains(&request.payee_regime)
            || (value.residents_only && !request.payee_resident)
        {
            continue;
        }
        let cap = Money::from_columns(value.annual_revenue_cap_minor, &value.currency)
            .map_err(|error| rule_invalid(&rule.code, error))?;
        // Trần tính bằng tiền khác loại với lần trả: không so được, không giảm (khấu trừ đủ an toàn hơn đoán tỉ giá).
        if cap.currency() != request.amount.currency() {
            continue;
        }
        let percent: Decimal =
            value.percent.parse().map_err(|error| rule_invalid(&rule.code, error))?;
        // Làm tròn xuống phần giảm: không bao giờ giảm quá phần trăm luật cho (thuế 5 đ giảm 1 đ, không 2 đ).
        for component in components.iter().filter(|component| component.tax_kind == value.tax_kind)
        {
            let amount =
                component.amount.apply_rate(percent / Decimal::new(100, 0), Rounding::Down)?;
            if !amount.is_positive() {
                continue;
            }
            applied.push(json!({"rule_id": rule.id, "tax_kind": value.tax_kind, "percent": value.percent, "annual_revenue_cap_minor": value.annual_revenue_cap_minor, "legal_basis": rule.legal_basis}));
            reductions.push(WithholdingReduction {
                tax_kind: value.tax_kind.clone(),
                percent: value.percent.clone(),
                amount,
                annual_revenue_cap: cap,
                legal_basis: rule.legal_basis.clone(),
            });
        }
    }
    Ok(WithholdingQuote {
        components,
        total,
        reductions,
        snapshot: json!({"on": day, "payer_kind": request.payer_kind, "payee_regime": request.payee_regime, "payee_resident": request.payee_resident, "business_line": request.business_line, "rates": used, "reductions": applied}),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::reduction_problems;

    /// Quy tắc giảm khấu trừ thay: đúng dạng thì nhận; phần trăm ngoài (0, 100], trần không dương, tiền lạ, danh sách
    /// rỗng hay trường lạ bị báo khi nhập gói.
    #[test]
    fn goi_kiem_quy_tac_giam_khau_tru() {
        let good = json!({"tax_kind": "pit", "percent": "30", "payer_kinds": ["marketplace"],
                          "payee_regimes": ["household"], "residents_only": true,
                          "annual_revenue_cap_minor": 10_000_000_000_i64, "currency": "VND"});
        assert!(reduction_problems(&good).is_empty());
        let with = |key: &str, value: serde_json::Value| {
            let mut changed = good.clone();
            changed[key] = value;
            reduction_problems(&changed)
        };
        assert!(!with("percent", "0".into()).is_empty());
        assert!(!with("percent", "100.5".into()).is_empty());
        assert!(with("percent", "100".into()).is_empty());
        assert!(!with("annual_revenue_cap_minor", 0.into()).is_empty());
        assert!(!with("currency", "XYZ".into()).is_empty());
        assert!(!with("payer_kinds", json!([])).is_empty());
        assert!(!with("extra", true.into()).is_empty());
    }
}
