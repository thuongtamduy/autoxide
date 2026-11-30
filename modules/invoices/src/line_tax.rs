//! Tính thuế các dòng của một chứng từ bán theo nhóm (D-20261130-invoice-line-price-mode): dòng chia theo (chế độ giá
//! của dòng, có thuế cố định hay không), mỗi nhóm một lần hỏi engine thuế — engine nhận một chế độ giá mỗi yêu cầu và
//! làm tròn một lần mỗi thuế suất trong yêu cầu. Chứng từ không dùng chế độ theo dòng hay thuế cố định chỉ có một nhóm:
//! một lần hỏi, số và ảnh chụp thuế y như trước.

use autoxide_kernel::error::Error;
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Date;
use autoxide_tax::api::{PriceMode, TaxEngine, TaxQuoteRequest, TaxableLine};
use serde_json::{Value, json};

use crate::documents::ComputedLine;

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
    pub for_business: bool,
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
        if request.for_business {
            quote_request = quote_request.for_business();
        }
        let quote = engine.quote(tenant, quote_request).await?;
        for taxed in &quote.lines {
            let Ok(index) = taxed.line_id.parse::<usize>() else { continue };
            let Some(line) = lines.get_mut(index) else { continue };
            let amount = line.net;
            line.net = taxed.net;
            line.tax = Money::sum(currency, taxed.taxes.iter().map(|tax| tax.amount))?;
            line.total = taxed.gross;
            line.rate_percent = taxed
                .taxes
                .iter()
                .find(|tax| tax.tax_kind == "vat" && !tax.exempt)
                .map(|tax| tax.rate_percent.clone());
            if let Some(fixed) = line.input.fixed_tax {
                keep_fixed_tax(line, amount, fixed, group.inclusive)?;
            }
        }
        if single {
            single_totals = Some((quote.net, quote.tax, quote.gross));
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

/// Giữ thuế cố định `fixed` cho dòng `line` (số tiền dòng `amount`, theo chế độ `inclusive`) khi nó lệch số engine vừa
/// tính không quá [`FIXED_TAX_TOLERANCE`]; lệch hơn thì giữ số engine (thuế suất của ngày lập hoá đơn).
fn keep_fixed_tax(
    line: &mut ComputedLine,
    amount: Money,
    fixed: Money,
    inclusive: bool,
) -> Result<(), Error> {
    if fixed.minor().abs_diff(line.tax.minor()) > FIXED_TAX_TOLERANCE.unsigned_abs() {
        tracing::warn!(
            fixed = fixed.minor(),
            computed = line.tax.minor(),
            "fixed line tax differs from the tax on the document's date; the computed tax is used"
        );
        return Ok(());
    }
    line.tax = fixed;
    if inclusive {
        line.total = amount;
        line.net = amount.checked_sub(fixed)?;
    } else {
        line.net = amount;
        line.total = amount.checked_add(fixed)?;
    }
    Ok(())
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
