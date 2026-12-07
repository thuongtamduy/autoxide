//! Dạng request của SePay eInvoice API v1, đúng như tài liệu công khai (xem đầu `lib.rs`), dựng từ
//! `EInvoice` của kernel. Không có I/O ở đây.

use autoxide_kernel::error::Error;
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::unstable::einvoice::{
    AdjustmentDirection, EInvoice, EInvoiceKind, EInvoiceLine, Party, Relation, not_supported,
    rejected,
};
use serde_json::{Map, Number, Value, json};

use crate::api::PROVIDER;

/// Mã mẫu hoá đơn của SePay: `1` — hoá đơn giá trị gia tăng, `2` — hoá đơn bán hàng (trang "Chi
/// tiết tài khoản nhà cung cấp").
pub(crate) fn template_code(kind: EInvoiceKind) -> Result<&'static str, Error> {
    match kind {
        EInvoiceKind::Vat => Ok("1"),
        EInvoiceKind::Sales => Ok("2"),
        _ => Err(not_supported(PROVIDER)),
    }
}

/// Mã tham chiếu của hoá đơn ở SePay: ID chứng từ. SePay chặn mã đã có hoá đơn
/// (`409 EINVOICE_DOCUMENT_EXISTED`), nên gửi lại cùng chứng từ không tạo hoá đơn thứ hai.
pub(crate) fn reference_code(invoice: &EInvoice) -> String {
    invoice.document_id.to_string()
}

/// `provider_ref` lưu ở `invoices`: `<reference_code>|<tracking_code>` — tra chi tiết theo mã
/// tham chiếu, hỏi trạng thái và tải file theo mã tracking. Mã tracking rỗng khi hoá đơn đã có từ
/// một lần gửi trước mà câu trả lời bị mất.
pub(crate) fn provider_ref(reference: &str, tracking: &str) -> String {
    format!("{reference}|{tracking}")
}

/// Tách `provider_ref` thành (mã tham chiếu, mã tracking nếu có).
pub(crate) fn split_provider_ref(provider_ref: &str) -> (&str, Option<&str>) {
    match provider_ref.split_once('|') {
        Some((reference, tracking)) => (reference, Some(tracking).filter(|t| !t.is_empty())),
        None => (provider_ref, None),
    }
}

/// Đường dẫn và các trường riêng của loại yêu cầu: hoá đơn mới, thay thế hay điều chỉnh.
pub(crate) fn endpoint(invoice: &EInvoice) -> Result<(&'static str, Map<String, Value>), Error> {
    let mut extra = Map::new();
    let Some(related) = &invoice.related else {
        return Ok(("/v1/invoices/create", extra));
    };
    // Hoá đơn gốc phải do chính bộ nối này gửi: mã tham chiếu của nó nằm trong `provider_ref`.
    let original = related
        .provider_ref
        .as_deref()
        .map(|reference| split_provider_ref(reference).0.to_owned())
        .filter(|reference| !reference.is_empty())
        .ok_or_else(|| rejected("the original invoice was not issued through SePay eInvoice"))?;
    extra.insert("original_invoice_reference_code".to_owned(), Value::String(original));
    match related.relation {
        Relation::Replacement => Ok(("/v1/invoices/replace", extra)),
        Relation::Adjustment => {
            extra.insert("adjustment_type".to_owned(), json!(adjustment_type(&invoice.lines)));
            Ok(("/v1/invoices/adjust", extra))
        }
    }
}

/// `adjustment_type` của SePay (tài liệu "Create Adjustment Invoice API": `increase`, `decrease`, `combined` — mỗi dòng
/// mang dấu riêng, `info` — không đổi tiền) suy từ hướng của từng dòng trong hợp đồng: mọi dòng tăng / mọi dòng giảm /
/// lẫn cả hai; không dòng nào có tiền: `info`. Trước đây đoán theo dấu tiền, mà hợp đồng ghi độ lớn (không âm) nên điều
/// chỉnh giảm thành tăng.
fn adjustment_type(lines: &[EInvoiceLine]) -> &'static str {
    let money = |line: &&EInvoiceLine| !line.total.is_zero() || !line.net.is_zero();
    let up =
        lines.iter().filter(money).any(|line| line.adjustment == AdjustmentDirection::Increase);
    let down =
        lines.iter().filter(money).any(|line| line.adjustment == AdjustmentDirection::Decrease);
    match (up, down) {
        (true, true) => "combined",
        (true, false) => "increase",
        (false, true) => "decrease",
        (false, false) => "info",
    }
}

/// Thuế suất SePay nhận: `0`, `5`, `8`, `10`; `-2` là không chịu thuế (KCT); `-1` là không kê khai, tính nộp
/// (KKKNT — tài liệu "Create Electronic Invoice API" của SePay: `-1` "not declared / not subject to VAT calculation").
fn tax_rate(rate_percent: Option<&str>, not_declared: bool) -> Result<i64, Error> {
    if not_declared {
        return Ok(-1);
    }
    let Some(raw) = rate_percent else { return Ok(-2) };
    let raw = raw.trim();
    // `"8.00"` và `"8"` là một: bỏ số 0 thừa sau dấu chấm.
    let rate =
        if raw.contains('.') { raw.trim_end_matches('0').trim_end_matches('.') } else { raw };
    match rate {
        "0" => Ok(0),
        "5" => Ok(5),
        "8" => Ok(8),
        "10" => Ok(10),
        _ => Err(rejected(format!("SePay eInvoice does not take the tax rate {raw}%"))),
    }
}

/// Số lượng (chữ thập phân của kernel) thành số JSON; SePay nhận tối đa 2 chữ số thập phân.
fn quantity(raw: &str) -> Result<Number, Error> {
    let trimmed = raw.trim();
    let decimals = trimmed.split_once('.').map_or(0, |(_, fraction)| fraction.len());
    let plain = trimmed.trim_start_matches('-');
    let well_formed = !plain.is_empty()
        && plain.chars().all(|c| c.is_ascii_digit() || c == '.')
        && plain.matches('.').count() <= 1;
    if !well_formed || decimals > 2 {
        return Err(rejected(format!(
            "SePay eInvoice takes quantities with at most 2 decimal places, not {raw}"
        )));
    }
    serde_json::from_str(trimmed)
        .map_err(|_| rejected(format!("the quantity {raw} is not a number")))
}

fn buyer(party: &Party) -> Value {
    let mut buyer = Map::new();
    // Có mã số thuế: người mua là tổ chức.
    let kind = if party.tax_code.is_some() { "company" } else { "personal" };
    buyer.insert("type".to_owned(), json!(kind));
    buyer.insert("name".to_owned(), json!(party.name));
    for (field, value) in
        [("tax_code", &party.tax_code), ("address", &party.address), ("email", &party.email)]
    {
        if let Some(value) = value {
            buyer.insert(field.to_owned(), json!(value));
        }
    }
    Value::Object(buyer)
}

/// Dòng `line` thành phần tử `items`. `negate`: dòng giảm của hoá đơn điều chỉnh — đơn giá, chiết khấu và tiền thuế gửi
/// số âm như mẫu "decrease" của SePay (với `decrease` SePay nhận cả hai dấu; với `combined` dấu là hướng của dòng).
fn item(line: &EInvoiceLine, sales: bool, negate: bool) -> Result<Value, Error> {
    let sign = |minor: i64| if negate { minor.saturating_neg() } else { minor };
    let mut item = Map::new();
    item.insert("line_number".to_owned(), json!(line.line_no));
    item.insert("line_type".to_owned(), json!(1));
    item.insert("item_name".to_owned(), json!(line.description));
    if let Some(unit) = &line.unit {
        item.insert("unit".to_owned(), json!(unit));
    }
    item.insert("quantity".to_owned(), Value::Number(quantity(&line.quantity)?));
    item.insert("unit_price".to_owned(), json!(sign(line.unit_price.minor())));
    // Chiết khấu theo số tiền của hợp đồng (`net` = đơn giá × số lượng − chiết khấu, `EInvoice::check` đã kiểm), để
    // SePay tính lại đúng tiền trước thuế — không suy lại từ đơn giá (trước đây bỏ mất khi tiền âm: lệch 1 đồng).
    if line.discount.is_positive() {
        item.insert("discount_amount".to_owned(), json!(sign(line.discount.minor())));
    }
    // Hoá đơn bán hàng (mẫu 2): SePay bỏ qua thuế suất và tiền thuế, nên không gửi.
    if !sales {
        item.insert(
            "tax_rate".to_owned(),
            json!(tax_rate(line.rate_percent.as_deref(), line.not_declared)?),
        );
        item.insert("tax_amount".to_owned(), json!(sign(line.tax.minor())));
    }
    Ok(Value::Object(item))
}

/// Thân request của `create` / `replace` / `adjust` cho `invoice`, với tài khoản nhà cung cấp
/// `provider_account` và ký hiệu `series` lấy từ SePay (API "chi tiết tài khoản" — không viết cứng:
/// phần `C{YY}` phải khớp năm hiện tại).
pub(crate) fn request_body(
    invoice: &EInvoice,
    provider_account: &str,
    series: &str,
    extra: Map<String, Value>,
) -> Result<Value, Error> {
    // Tài liệu: VND, USD, CAD. Bộ nối này chỉ gửi đồng Việt Nam (số nguyên đồng, không quy đổi).
    if invoice.currency != Currency::VND {
        return Err(not_supported(PROVIDER));
    }
    let template = template_code(invoice.kind)?;
    // Hoá đơn sai (số âm, `net` lệch đơn giá × số lượng − chiết khấu, tổng theo thuế suất lệch dòng…): từ chối ở đây,
    // không để cơ quan thuế nhận chứng từ sai; `einvoice.rejected` để người sửa rồi gửi lại cùng số.
    invoice.check().map_err(|error| {
        let problems: Vec<String> = error
            .fields()
            .iter()
            .map(|field| format!("{} {}", field.field, field.message))
            .collect();
        rejected(problems.join("; "))
    })?;
    let sales = invoice.kind == EInvoiceKind::Sales;
    let adjustment =
        invoice.related.as_ref().is_some_and(|related| related.relation == Relation::Adjustment);
    let kind = adjustment.then(|| adjustment_type(&invoice.lines));
    let items = invoice
        .lines
        .iter()
        .map(|line| {
            item(line, sales, adjustment && line.adjustment == AdjustmentDirection::Decrease)
        })
        .collect::<Result<Vec<_>, _>>()?;
    // Tổng: cộng có kiểm tràn; điều chỉnh giảm mang dấu âm như các dòng. Điều chỉnh `combined`: tổng theo thuế suất trộn
    // hai hướng nên không gửi — SePay tự tính từ các dòng (tài liệu: thiếu `total_amount` thì tính từ dòng).
    let mut total = Money::zero(invoice.currency);
    for rate in &invoice.totals {
        total = total.checked_add(rate.net)?.checked_add(rate.tax)?;
    }
    let total =
        if kind == Some("decrease") { total.minor().saturating_neg() } else { total.minor() };
    let combined = kind == Some("combined");
    let payment_method = match invoice.payment_method.as_str() {
        known @ ("TM" | "CK" | "TM/CK") => known,
        _ => "KHAC",
    };
    let mut body = Map::new();
    body.insert("provider_account_id".to_owned(), json!(provider_account));
    body.insert("reference_code".to_owned(), json!(reference_code(invoice)));
    // Tài liệu: `YYYY-MM-DD HH:mm:ss`, chỉ nhận ngày hiện tại.
    body.insert("issued_date".to_owned(), json!(format!("{} 00:00:00", invoice.issue_date)));
    body.insert("currency".to_owned(), json!("VND"));
    body.insert("payment_method".to_owned(), json!(payment_method));
    // Phải là boolean thật; `false`: xuất và phát hành luôn.
    body.insert("is_draft".to_owned(), json!(false));
    body.insert("buyer".to_owned(), buyer(&invoice.buyer));
    body.insert("items".to_owned(), Value::Array(items));
    if invoice.related.is_none() {
        body.insert("template_code".to_owned(), json!(template));
        body.insert("invoice_series".to_owned(), json!(series));
    }
    if !invoice.totals.is_empty() && !combined {
        body.insert("total_amount".to_owned(), json!(total));
    }
    body.extend(extra);
    Ok(Value::Object(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thue_suat_theo_bang_cua_sepay() {
        for (raw, wanted) in [
            (None, -2),
            (Some("0"), 0),
            (Some("0.00"), 0),
            (Some("5"), 5),
            (Some("8.0"), 8),
            (Some("10"), 10),
            (Some("10.00"), 10),
        ] {
            assert_eq!(tax_rate(raw, false).unwrap(), wanted, "{raw:?}");
        }
        for bad in ["3.5", "1", "100", "-2", "abc", ""] {
            assert_eq!(
                tax_rate(Some(bad), false).unwrap_err().code(),
                "einvoice.rejected",
                "{bad}"
            );
        }
        // Không kê khai, tính nộp (nông sản thô bán giữa doanh nghiệp): `-1`, khác không chịu thuế `-2`.
        assert_eq!(tax_rate(None, true).unwrap(), -1);
    }

    #[test]
    fn so_luong_toi_da_hai_chu_so_thap_phan() {
        assert_eq!(quantity("2").unwrap().to_string(), "2");
        assert_eq!(quantity("1.5").unwrap().to_string(), "1.5");
        assert_eq!(quantity("-0.25").unwrap().to_string(), "-0.25");
        for bad in ["1.234", "", "1e3", "1.2.3", "abc", "--1"] {
            assert!(quantity(bad).is_err(), "{bad}");
        }
    }

    // Chiết khấu gửi đi là chiết khấu của hợp đồng (không suy lại từ đơn giá); dòng giảm của điều chỉnh `combined` đổi
    // dấu đơn giá, chiết khấu, tiền thuế.
    #[test]
    fn chiet_khau_lay_tu_hop_dong_va_dau_theo_huong() {
        use autoxide_kernel::money::Money;
        let vnd = |minor| Money::new(minor, Currency::VND);
        let line = |quantity: &str, unit: i64, net: i64, tax: i64, discount: i64| {
            EInvoiceLine::new(1, "A", quantity, vnd(unit), vnd(net), vnd(tax))
                .unwrap()
                .discount(vnd(discount))
        };
        let sent = item(&line("2", 100_000, 190_000, 19_000, 10_000), false, false).unwrap();
        assert_eq!(sent["discount_amount"], json!(10_000));
        // Dòng nhập giá gồm thuế: phần làm tròn lên đơn giá chưa thuế (1 đồng) là chiết khấu, đúng như bên lập gửi.
        let rounded = item(&line("3", 9_092, 27_275, 2_728, 1), false, false).unwrap();
        assert_eq!(
            (&rounded["unit_price"], &rounded["discount_amount"]),
            (&json!(9_092), &json!(1))
        );
        assert!(
            item(&line("1", 27_778, 27_778, 2_222, 0), false, false)
                .unwrap()
                .get("discount_amount")
                .is_none()
        );
        // Dòng giảm của điều chỉnh lẫn hướng: đổi dấu, số lượng giữ dương.
        let down = item(&line("2", 100_000, 190_000, 19_000, 10_000), false, true).unwrap();
        assert_eq!(
            (&down["quantity"], &down["unit_price"], &down["discount_amount"], &down["tax_amount"]),
            (&json!(2), &json!(-100_000), &json!(-10_000), &json!(-19_000))
        );
    }

    #[test]
    fn huong_dieu_chinh_theo_dong() {
        use autoxide_kernel::money::Money;
        let vnd = |minor| Money::new(minor, Currency::VND);
        let line = |direction, amount| {
            EInvoiceLine::new(1, "A", "1", vnd(amount), vnd(amount), vnd(0))
                .unwrap()
                .adjustment(direction)
        };
        let (up, down) = (AdjustmentDirection::Increase, AdjustmentDirection::Decrease);
        assert_eq!(adjustment_type(&[line(up, 1)]), "increase");
        assert_eq!(adjustment_type(&[line(down, 1), line(down, 2)]), "decrease");
        assert_eq!(adjustment_type(&[line(up, 1), line(down, 2)]), "combined");
        assert_eq!(adjustment_type(&[line(down, 0)]), "info");
        // Dòng không có tiền không quyết định hướng.
        assert_eq!(adjustment_type(&[line(down, 5), line(up, 0)]), "decrease");
    }

    #[test]
    fn tach_provider_ref() {
        assert_eq!(split_provider_ref("ref-1|trk-1"), ("ref-1", Some("trk-1")));
        assert_eq!(split_provider_ref("ref-1|"), ("ref-1", None));
        assert_eq!(split_provider_ref("ref-1"), ("ref-1", None));
        assert_eq!(provider_ref("a", "b"), "a|b");
    }
}
