//! Tính thuế các dòng của một chứng từ bán theo nhóm: dòng chia theo (chế độ giá
//! của dòng, có thuế cố định hay không), mỗi nhóm một lần hỏi engine thuế — engine nhận một chế độ giá mỗi yêu cầu và
//! làm tròn một lần mỗi thuế suất trong yêu cầu. Chứng từ không dùng chế độ theo dòng hay thuế cố định chỉ có một nhóm:
//! một lần hỏi, số và ảnh chụp thuế y như trước.

use autoxide_kernel::error::Error;
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Date;
use autoxide_kernel::unstable::decimal::{Decimal, Rounding};
use autoxide_tax::api::{BuyerKind, PriceMode, TaxEngine, TaxQuoteRequest, TaxableLine};
use serde_json::{Value, json};

use crate::documents::ComputedLine;

/// Loại thuế tiêu thụ đặc biệt (`TaxComponent::tax_kind`). Nằm trong giá tính GTGT (Luật Thuế GTGT 48/2024/QH15 Điều 7
/// khoản 1: hàng chịu TTĐB, giá tính thuế là giá bán đã có TTĐB, chưa có GTGT — do AI rà 06/12/2026): trên dòng hoá
/// đơn nó thuộc thành tiền chưa thuế (`net`), không thuộc tiền thuế GTGT (`tax`); số của nó giữ ở `excise` để ghi sổ
/// riêng (`tax.excise_payable`).
const EXCISE: &str = "excise";

/// Thuế cố định được giữ khi lệch số engine tính không quá ngần này đơn vị tiền nhỏ nhất (chênh do làm tròn chung một
/// thuế suất); lệch hơn là thuế suất đã đổi — dùng số engine tính.
const FIXED_TAX_TOLERANCE: i64 = 1;

/// Những gì chung cho mọi lần hỏi engine của một chứng từ.
pub(crate) struct Request<'a> {
    pub jurisdiction: &'a str,
    pub on: Date,
    pub seller: OrgId,
    pub currency: Currency,
    pub prices_include_tax: bool,
    /// Loại người mua (`buyer.kind` của chứng từ): quy tắc "không kê khai" của gói thuế phụ thuộc nó.
    pub buyer: BuyerKind,
}

/// Tổng của chứng từ sau khi tính thuế.
pub(crate) struct Taxed {
    pub subtotal: Money,
    pub tax: Money,
    pub total: Money,
    pub snapshot: Value,
}

/// Một nhóm dòng hỏi engine cùng lúc.
struct Group {
    inclusive: bool,
    fixed: bool,
    lines: Vec<usize>,
}

/// Chia các dòng không phải ghi chú thành nhóm. Nhóm theo chế độ của chứng từ, không thuế cố định đứng đầu (ảnh chụp
/// chính của chứng từ là ảnh của nhóm đó); các nhóm khác theo thứ tự dòng đầu tiên của chúng.
fn groups(lines: &[ComputedLine], document_inclusive: bool) -> Vec<Group> {
    let mut found: Vec<Group> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if line.input.kind == "note" {
            continue;
        }
        let inclusive = line.input.prices_include_tax.unwrap_or(document_inclusive);
        let fixed = line.input.fixed_tax.is_some();
        match found.iter_mut().find(|group| group.inclusive == inclusive && group.fixed == fixed) {
            Some(group) => group.lines.push(index),
            None => found.push(Group { inclusive, fixed, lines: vec![index] }),
        }
    }
    if let Some(main) =
        found.iter().position(|group| group.inclusive == document_inclusive && !group.fixed)
    {
        let group = found.remove(main);
        found.insert(0, group);
    }
    // Chứng từ chỉ có dòng ghi chú: vẫn hỏi một lần như trước (engine trả số 0 và ảnh chụp).
    if found.is_empty() {
        found.push(Group { inclusive: document_inclusive, fixed: false, lines: Vec::new() });
    }
    found
}

/// Tính thuế các dòng `lines` (ghi vào từng dòng) và trả tổng của chứng từ.
pub(crate) async fn tax_lines(
    engine: &dyn TaxEngine,
    tenant: &TenantContext,
    request: &Request<'_>,
    lines: &mut [ComputedLine],
) -> Result<Taxed, Error> {
    let currency = request.currency;
    let groups = groups(lines, request.prices_include_tax);
    let single = groups.len() == 1 && !groups[0].fixed;
    let mut snapshots = Vec::with_capacity(groups.len());
    let mut single_totals = None;
    for group in &groups {
        let taxable: Vec<TaxableLine> = group
            .lines
            .iter()
            .filter_map(|&index| lines.get(index).map(|line| (index, line)))
            .map(|(index, line)| {
                let category = line.input.tax_category.clone().unwrap_or_default();
                TaxableLine::new(index.to_string(), category, line.net).with_quantity(line.quantity)
            })
            .collect();
        let mode = if group.inclusive { PriceMode::Inclusive } else { PriceMode::Exclusive };
        let mut quote_request = TaxQuoteRequest::new(
            request.jurisdiction.to_owned(),
            request.on,
            request.seller,
            mode,
            currency,
            taxable,
        );
        quote_request = quote_request.buyer(request.buyer);
        let quote = engine.quote(tenant, quote_request).await?;
        // (dòng, số tiền dòng trước khi engine ghi đè, thuế cố định) của các dòng mang thuế cố định.
        let mut fixed = Vec::new();
        for taxed in &quote.lines {
            let Ok(index) = taxed.line_id.parse::<usize>() else { continue };
            let Some(line) = lines.get_mut(index) else { continue };
            let amount = line.net;
            let excise = Money::sum(
                currency,
                taxed.taxes.iter().filter(|tax| tax.tax_kind == EXCISE).map(|tax| tax.amount),
            )?;
            line.net = taxed.net.checked_add(excise)?;
            line.tax = Money::sum(
                currency,
                taxed.taxes.iter().filter(|tax| tax.tax_kind != EXCISE).map(|tax| tax.amount),
            )?;
            line.excise = excise;
            line.total = taxed.gross;
            line.rate_percent = taxed
                .taxes
                .iter()
                .find(|tax| tax.tax_kind == "vat" && !tax.exempt && !tax.not_declared)
                .map(|tax| tax.rate_percent.clone());
            line.vat_not_declared =
                taxed.taxes.iter().any(|tax| tax.tax_kind == "vat" && tax.not_declared);
            if let Some(tax) = line.input.fixed_tax {
                fixed.push(FixedTax { index, amount, tax });
            }
        }
        keep_fixed_taxes(lines, &fixed, group.inclusive, currency)?;
        if single {
            // TTĐB chuyển từ tiền thuế sang thành tiền chưa thuế (như từng dòng); tổng phải trả không đổi.
            let excise = Money::sum(currency, lines.iter().map(|line| line.excise))?;
            single_totals =
                Some((quote.net.checked_add(excise)?, quote.tax.checked_sub(excise)?, quote.gross));
        }
        snapshots.push((group.inclusive, group.fixed, quote.snapshot));
    }
    // Một nhóm: tổng và ảnh chụp đúng như engine trả (như trước khi có chế độ theo dòng).
    if let Some((subtotal, tax, total)) = single_totals {
        let snapshot = snapshots.pop().map(|(_, _, snapshot)| snapshot).unwrap_or(Value::Null);
        return Ok(Taxed { subtotal, tax, total, snapshot });
    }
    let subtotal = Money::sum(currency, lines.iter().map(|line| line.net))?;
    let tax = Money::sum(currency, lines.iter().map(|line| line.tax))?;
    let total = Money::sum(currency, lines.iter().map(|line| line.total))?;
    Ok(Taxed { subtotal, tax, total, snapshot: combined(snapshots) })
}

/// Một dòng mang thuế cố định trong một nhóm.
struct FixedTax {
    index: usize,
    /// Số tiền của dòng như người gọi đưa (trước khi engine tách thuế).
    amount: Money,
    tax: Money,
}

/// Giữ thuế cố định theo **từng thuế suất** của nhóm (kiểm độc lập #733): một dòng giữ được khi thuế engine tính cho nó
/// lớn hơn 0 (dòng miễn / không chịu thuế / 0% không bao giờ mang thuế) và lệch không quá [`FIXED_TAX_TOLERANCE`]; các
/// dòng giữ được cùng thuế suất chỉ được giữ khi tổng thuế cố định của chúng lệch tổng thuế engine không quá ngần ấy —
/// nhiều dòng mỗi dòng lệch một đồng không cộng dồn thành chênh lớn. Dòng không đạt dùng số engine (thuế suất của
/// ngày lập).
fn keep_fixed_taxes(
    lines: &mut [ComputedLine],
    fixed: &[FixedTax],
    inclusive: bool,
    currency: Currency,
) -> Result<(), Error> {
    let tolerance = FIXED_TAX_TOLERANCE.unsigned_abs();
    let mut rates: Vec<Option<String>> = Vec::new();
    for item in fixed {
        if let Some(line) = lines.get(item.index)
            && !rates.contains(&line.rate_percent)
        {
            rates.push(line.rate_percent.clone());
        }
    }
    for rate in rates {
        // Dòng giữ được: thuế engine > 0 và lệch thuế cố định không quá dung sai; dòng khác dùng số engine.
        let members: Vec<&FixedTax> = fixed
            .iter()
            .filter(|item| {
                lines.get(item.index).is_some_and(|line| {
                    line.rate_percent == rate
                        && line.tax.minor() > 0
                        && item.tax.minor().abs_diff(line.tax.minor()) <= tolerance
                })
            })
            .collect();
        let at_rate = fixed
            .iter()
            .filter(|item| lines.get(item.index).is_some_and(|line| line.rate_percent == rate))
            .count();
        if members.len() < at_rate {
            tracing::warn!(
                rate = rate.as_deref().unwrap_or("none"),
                lines = at_rate - members.len(),
                "fixed line tax differs from the tax on the document's date; the computed tax is used"
            );
        }
        let computed: Vec<Money> =
            members.iter().filter_map(|item| lines.get(item.index).map(|line| line.tax)).collect();
        let fixed_sum = Money::sum(currency, members.iter().map(|item| item.tax))?;
        let computed_sum = Money::sum(currency, computed.iter().copied())?;
        if fixed_sum.minor().abs_diff(computed_sum.minor()) > tolerance {
            tracing::warn!(
                rate = rate.as_deref().unwrap_or("none"),
                fixed = fixed_sum.minor(),
                computed = computed_sum.minor(),
                "fixed line taxes add up to more than the tolerance away from the computed tax; the computed tax is used"
            );
            continue;
        }
        for item in members {
            if let Some(line) = lines.get_mut(item.index) {
                line.tax = item.tax;
                if inclusive {
                    line.total = item.amount;
                    line.net = item.amount.checked_sub(item.tax)?;
                } else {
                    // Giá chưa thuế của dòng chưa gồm TTĐB; thành tiền chưa GTGT thì gồm.
                    line.net = item.amount.checked_add(line.excise)?;
                    line.total = line.net.checked_add(item.tax)?;
                }
            }
        }
    }
    Ok(())
}

/// Đơn giá **chưa thuế** gửi nhà cung cấp hoá đơn điện tử (kiểm độc lập #733): đơn giá trên hoá đơn GTGT là giá chưa
/// thuế (NĐ 123/2020/NĐ-CP Điều 10 khoản 6). Dòng giá chưa thuế gửi nguyên đơn giá. Dòng giá gồm thuế: chiết khấu chia
/// theo tỉ lệ chưa thuế / gồm thuế của dòng, rồi đơn giá = (chưa thuế + chiết khấu chưa thuế) ÷ số lượng, **làm tròn
/// lên** — đơn giá × số lượng không bao giờ nhỏ hơn số chưa thuế, phần dư (dưới một đơn vị mỗi đơn vị số lượng) là
/// chiết khấu nhà cung cấp nhận, nên thành tiền chưa thuế của dòng khớp đúng `net`. Hàng chịu TTĐB (`excise` > 0):
/// đơn giá trên hoá đơn GTGT là giá đã có TTĐB, chưa có GTGT — dòng giá chưa thuế cũng tính lại như vậy, chiết khấu
/// nâng theo tỉ lệ `net` ÷ (`net` − `excise`).
pub(crate) fn invoiced_unit_price(
    unit_price: Money,
    quantity: Decimal,
    discount: Money,
    net: Money,
    total: Money,
    excise: Money,
    inclusive: bool,
) -> Result<Money, Error> {
    if quantity <= Decimal::ZERO || total.minor() <= 0 {
        return Ok(unit_price);
    }
    // Phần của chiết khấu (theo cùng cách giá nhập) thuộc thành tiền chưa GTGT.
    let base = if inclusive {
        if net == total {
            return Ok(unit_price);
        }
        total
    } else {
        if !excise.is_positive() {
            return Ok(unit_price);
        }
        net.checked_sub(excise)?
    };
    if base.minor() <= 0 {
        return Ok(unit_price);
    }
    let share = Decimal::from(net.minor())
        .checked_div(Decimal::from(base.minor()))
        .ok_or_else(out_of_range)?;
    let discount = discount.apply_rate(share, Rounding::HalfUp)?;
    let before_discount = net.checked_add(discount)?;
    let per_unit = before_discount.to_decimal().checked_div(quantity).ok_or_else(out_of_range)?;
    Money::from_decimal(per_unit, net.currency(), Rounding::Ceiling)
}

fn out_of_range() -> Error {
    Error::internal("invoice line amounts are out of range")
}

/// Ảnh chụp của chứng từ nhiều nhóm: ảnh của nhóm đầu, thêm `groups` (ảnh của từng nhóm, kèm chế độ giá và cờ thuế cố
/// định) để đọc lại được cách tính của mọi dòng.
fn combined(snapshots: Vec<(bool, bool, Value)>) -> Value {
    let mut main = snapshots.first().map(|(_, _, snapshot)| snapshot.clone()).unwrap_or(json!({}));
    let groups: Vec<Value> = snapshots
        .into_iter()
        .map(|(inclusive, fixed, snapshot)| {
            json!({
                "price_mode": if inclusive { "inclusive" } else { "exclusive" },
                "fixed_tax": fixed,
                "snapshot": snapshot,
            })
        })
        .collect();
    if let Some(object) = main.as_object_mut() {
        object.insert("groups".to_owned(), Value::Array(groups));
    }
    main
}

#[cfg(test)]
#[path = "line_tax_tests.rs"]
mod tests;
