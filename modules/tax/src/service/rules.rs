//! Quy tắc của gói thuế (mã, dạng giá trị, cách tra theo ngày hiệu lực): múi giờ của vùng thuế, ngưỡng hoá đơn điện tử,
//! cấm huỷ hoá đơn đã gửi, thuế không kê khai theo loại người mua. Không chạm database — test riêng được.

use autoxide_kernel::error::Error;
use autoxide_kernel::time::{Date, Timestamp};

use super::Tables;
use crate::api::BuyerKind;
use crate::entity::Rule;

/// Mã quy tắc trong gói thuế khai múi giờ của vùng thuế: ngày thuế, ngày lập hoá đơn tính theo nó.
pub(crate) const TIME_ZONE_RULE: &str = "tax_date.time_zone";

/// Mã quy tắc trong gói thuế: dưới ngưỡng doanh thu năm này người bán thuộc chế độ đã nêu không bắt buộc dùng hoá
/// đơn điện tử (`{"regimes": [...], "annual_revenue_minor": ..., "currency": "VND"}`; Việt Nam: NĐ 68/2026/NĐ-CP).
pub(crate) const NOT_REQUIRED_RULE: &str = "einvoice.not_required_below";

/// Quy tắc trong gói không đọc được: lỗi, không đoán (gói nhập hỏng).
pub(super) fn rule_invalid(code: &str, error: impl std::fmt::Display) -> Error {
    Error::internal(format!("the tax pack rule {code} cannot be read: {error}"))
}

/// Mã quy tắc trong gói thuế: có được huỷ hoá đơn điện tử đã gửi cơ quan thuế không (`{"allowed": bool}`).
pub(crate) const CANCEL_RULE: &str = "einvoice.cancel_after_submission";

/// Mã quy tắc trong gói thuế: hàng của các nhóm đã nêu, người bán thuộc chế độ đã nêu, bán cho người mua thuộc loại đã
/// nêu thì không phải kê khai, tính nộp thuế `tax_kind` (thuế 0, đánh dấu riêng — khác không chịu thuế và 0%). Giá trị:
/// `{"tax_kind": "vat", "categories": [...], "seller_regimes": [...], "buyer_kinds": [...]}`. Việt Nam: nông sản thô
/// doanh nghiệp bán cho doanh nghiệp từ 01/01/2026 (Luật 149/2025/QH15).
pub(crate) const NOT_DECLARED_RULE: &str = "vat.not_declared";

/// Giá trị của quy tắc [`NOT_DECLARED_RULE`].
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NotDeclaredRule {
    pub tax_kind: String,
    pub categories: Vec<String>,
    pub seller_regimes: Vec<String>,
    pub buyer_kinds: Vec<String>,
}

/// Ngày của lúc `at` theo múi giờ trong giá trị JSON (dạng chuỗi) của quy tắc [`TIME_ZONE_RULE`]
/// (`{"time_zone": "…"}`); `None` khi giá trị không có múi giờ hợp lệ. Kiểu múi giờ của kernel không lộ ra đây:
/// module không phụ thuộc thẳng thư viện thời gian.
pub(super) fn rule_date(raw: &str, at: Timestamp) -> Option<Date> {
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    let zone = value["time_zone"].as_str().and_then(autoxide_kernel::time::TimeZone::get)?;
    Some(at.date_in(&zone))
}

/// `from <= on < to` (nửa mở), ngày dạng `YYYY-MM-DD` so sánh như chữ.
pub(super) fn in_force(from: &str, to: Option<&str>, on: &str) -> bool {
    from <= on && to.is_none_or(|to| on < to)
}

/// Ngày của `at` theo quy tắc [`TIME_ZONE_RULE`] của vùng `jurisdiction` trong `tables` (xem
/// `TaxService::jurisdiction_date`). Tách khỏi service để test không cần database.
pub(super) fn jurisdiction_date_in(
    tables: &Tables,
    jurisdiction: &str,
    at: Timestamp,
) -> Option<Date> {
    // Tìm quy tắc theo ngày UTC: múi giờ của một vùng không đổi sát ranh giới ngày.
    let day = at.date_utc().format("%Y-%m-%d").to_string();
    tables
        .rules
        .iter()
        .filter(|rule| {
            rule.jurisdiction == jurisdiction
                && rule.code == TIME_ZONE_RULE
                && in_force(&rule.effective_from, rule.effective_to.as_deref(), &day)
        })
        .find_map(|rule| rule_date(&rule.value, at))
}

/// Các quy tắc [`NOT_DECLARED_RULE`] đang hiệu lực ngày `on` ở vùng `jurisdiction` áp cho người bán chế độ `regime` bán
/// cho người mua loại `buyer`. Giá trị hỏng là lỗi (gói nhập hỏng), không đoán.
pub(super) fn not_declared_rules<'a>(
    tables: &'a Tables,
    jurisdiction: &str,
    on: Date,
    regime: &str,
    buyer: BuyerKind,
) -> Result<Vec<(&'a Rule, NotDeclaredRule)>, Error> {
    let day = on.format("%Y-%m-%d").to_string();
    let mut found = Vec::new();
    for rule in tables.rules.iter().filter(|rule| {
        rule.jurisdiction == jurisdiction
            && rule.code == NOT_DECLARED_RULE
            && in_force(&rule.effective_from, rule.effective_to.as_deref(), &day)
    }) {
        let value: NotDeclaredRule =
            serde_json::from_str(&rule.value).map_err(|error| rule_invalid(&rule.code, error))?;
        if value.seller_regimes.iter().any(|name| name == regime)
            && value.buyer_kinds.iter().any(|name| name == buyer.as_str())
        {
            found.push((rule, value));
        }
    }
    Ok(found)
}

/// Mã các vùng thuế trong `tables` không có múi giờ đang hiệu lực lúc `at`, theo thứ tự đã nhập.
pub(super) fn without_time_zone(tables: &Tables, at: Timestamp) -> Vec<String> {
    tables
        .jurisdictions
        .iter()
        .filter(|found| jurisdiction_date_in(tables, &found.code, at).is_none())
        .map(|found| found.code.clone())
        .collect()
}
