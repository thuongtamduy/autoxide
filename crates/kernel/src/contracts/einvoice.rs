//! E-invoicing through a provider (step 36): shared traits that let the `invoices` module send invoices to an
//! e-invoice service provider (which forwards them to the tax authority) without depending on any specific
//! provider.
//!
//! A provider's adapter is its own module that depends only on the kernel and is registered BEFORE
//! `invoices`, contributing via `context.contribute::<dyn EInvoiceProvider>(...)`. Every function takes the
//! tenant (`TenantId`): the adapter reads that tenant's connection settings itself. Tests use
//! `FakeEInvoiceProvider` from the testkit.
use crate::time::Date;
use uuid::Uuid;

use crate::error::{Error, ErrorKind};
use crate::money::{Currency, Money};
use crate::tenancy::TenantId;

/// Kind of e-invoice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum EInvoiceKind {
    /// Value-added tax invoice.
    Vat,
    /// Sales invoice.
    Sales,
    /// Invoice generated from a cash register.
    CashRegister,
    /// Personal income tax withholding certificate.
    WithholdingCertificate,
}

impl EInvoiceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EInvoiceKind::Vat => "vat",
            EInvoiceKind::Sales => "sales",
            EInvoiceKind::CashRegister => "cash_register",
            EInvoiceKind::WithholdingCertificate => "withholding_certificate",
        }
    }
}

/// What a provider can do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct EInvoiceCapabilities {
    pub kinds: Vec<EInvoiceKind>,
    /// The provider assigns invoice numbers itself (an internal number is still assigned; the provider's number is stored on acceptance).
    pub assigns_numbers: bool,
    pub adjust: bool,
    pub replace: bool,
    pub cancel: bool,
}

impl EInvoiceCapabilities {
    pub fn new(kinds: &[EInvoiceKind]) -> Self {
        EInvoiceCapabilities { kinds: kinds.to_vec(), ..EInvoiceCapabilities::default() }
    }

    /// Adjusting, replacing and cancelling are all supported.
    #[must_use]
    pub fn with_corrections(mut self) -> Self {
        self.adjust = true;
        self.replace = true;
        self.cancel = true;
        self
    }

    #[must_use]
    pub fn assigning_numbers(mut self) -> Self {
        self.assigns_numbers = true;
        self
    }
}

/// A party on the invoice (snapshot taken when issued).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Party {
    pub name: String,
    pub tax_code: Option<String>,
    /// Address as a single line of text.
    pub address: Option<String>,
    pub email: Option<String>,
}

impl Party {
    pub fn new(name: impl Into<String>) -> Self {
        Party { name: name.into(), ..Party::default() }
    }

    #[must_use]
    pub fn tax_code(mut self, code: Option<String>) -> Self {
        self.tax_code = code;
        self
    }

    #[must_use]
    pub fn address(mut self, address: Option<String>) -> Self {
        self.address = address;
        self
    }

    #[must_use]
    pub fn email(mut self, email: Option<String>) -> Self {
        self.email = email;
        self
    }
}

/// One invoice line.
///
/// **Amounts are sizes, never signed**: quantity, unit price, discount, net, tax and total are all zero or more, also
/// on an adjustment invoice — whether an adjustment line adds to or takes away from the original invoice is its
/// [`adjustment`](EInvoiceLine::adjustment) direction. A provider whose format wants a decrease as negative numbers
/// negates them itself. `net` = unit price × quantity (rounded half away from zero to the smallest unit) − discount.
/// [`EInvoice::check`] enforces all of this.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct EInvoiceLine {
    pub line_no: i32,
    pub description: String,
    pub unit: Option<String>,
    /// Quantity, normalized decimal string (e.g. `"2"`, `"1.5"`).
    pub quantity: String,
    pub unit_price: Money,
    /// Discount on the line (trade discount), already taken out of `net`: a provider that wants the amount before
    /// discount and the discount apart sends `net + discount` and `discount`, instead of working it out from the
    /// unit price and the quantity (rounding made that 1 dong off).
    pub discount: Money,
    /// Amount before tax (after discount).
    pub net: Money,
    /// Tax rate (e.g. `"8"`), `None` when not taxable or not declared.
    pub rate_percent: Option<String>,
    /// The goods are taxable but the seller neither declares nor pays the tax on this sale (Vietnam: raw farm
    /// products resold between enterprises; "KKKNT" on the invoice). `rate_percent` is `None` then.
    pub not_declared: bool,
    pub tax: Money,
    pub total: Money,
    /// On an adjustment invoice ([`Relation::Adjustment`]): whether this line adds to the original invoice or takes
    /// away from it (Decree 123/2020 Article 19: an adjustment states the amounts to increase or decrease; one
    /// adjustment may do both on different lines). Ignored on other invoices. Default: [`AdjustmentDirection::Increase`]
    /// — an issuer making a decrease must say so on every line it decreases.
    pub adjustment: AdjustmentDirection,
}

/// Whether a line of an adjustment invoice adds to the original invoice or takes away from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum AdjustmentDirection {
    #[default]
    Increase,
    Decrease,
}

impl AdjustmentDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            AdjustmentDirection::Increase => "increase",
            AdjustmentDirection::Decrease => "decrease",
        }
    }
}

impl EInvoiceLine {
    /// Line `line_no`: quantity (decimal string), unit price, amount before tax, tax; `total` is `net + tax`.
    /// `net` and `tax` in different currencies, or a total beyond the money range, is an error (never a silently wrong
    /// total).
    pub fn new(
        line_no: i32,
        description: impl Into<String>,
        quantity: impl Into<String>,
        unit_price: Money,
        net: Money,
        tax: Money,
    ) -> Result<Self, Error> {
        let total = net.checked_add(tax)?;
        Ok(EInvoiceLine {
            line_no,
            description: description.into(),
            unit: None,
            quantity: quantity.into(),
            unit_price,
            discount: Money::zero(net.currency()),
            net,
            rate_percent: None,
            not_declared: false,
            tax,
            total,
            adjustment: AdjustmentDirection::Increase,
        })
    }

    /// Sets the direction of the line on an adjustment invoice (see [`EInvoiceLine::adjustment`]).
    #[must_use]
    pub fn adjustment(mut self, direction: AdjustmentDirection) -> Self {
        self.adjustment = direction;
        self
    }

    #[must_use]
    pub fn unit(mut self, unit: Option<String>) -> Self {
        self.unit = unit;
        self
    }

    #[must_use]
    pub fn rate_percent(mut self, rate: Option<String>) -> Self {
        self.rate_percent = rate;
        self
    }

    /// The discount already taken out of `net` (see [`EInvoiceLine::discount`]).
    #[must_use]
    pub fn discount(mut self, discount: Money) -> Self {
        self.discount = discount;
        self
    }

    /// Mark the line "not declared, not paid" (see [`EInvoiceLine::not_declared`]).
    #[must_use]
    pub fn not_declared(mut self, not_declared: bool) -> Self {
        self.not_declared = not_declared;
        self
    }
}

/// Totals per tax rate.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct EInvoiceTaxTotal {
    pub rate_percent: Option<String>,
    /// Total of the lines marked "not declared, not paid" (see [`EInvoiceLine::not_declared`]).
    pub not_declared: bool,
    pub net: Money,
    pub tax: Money,
}

impl EInvoiceTaxTotal {
    pub fn new(rate_percent: Option<String>, net: Money, tax: Money) -> Self {
        EInvoiceTaxTotal { rate_percent, not_declared: false, net, tax }
    }

    /// Mark the total as the one of the "not declared, not paid" lines.
    #[must_use]
    pub fn not_declared(mut self, not_declared: bool) -> Self {
        self.not_declared = not_declared;
        self
    }
}

/// Relationship to an already issued invoice (Decree 123/2020 Article 19, amended by Decree 70/2025). An adjustment
/// states per line whether it increases or decreases ([`EInvoiceLine::adjustment`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relation {
    Adjustment,
    Replacement,
}

/// Related invoice (the one being adjusted / replaced).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RelatedInvoice {
    pub relation: Relation,
    pub provider_ref: Option<String>,
    pub series: String,
    pub number: i64,
    pub issue_date: Date,
}

impl RelatedInvoice {
    pub fn new(
        relation: Relation,
        series: impl Into<String>,
        number: i64,
        issue_date: Date,
    ) -> Self {
        RelatedInvoice { relation, provider_ref: None, series: series.into(), number, issue_date }
    }

    #[must_use]
    pub fn provider_ref(mut self, reference: Option<String>) -> Self {
        self.provider_ref = reference;
        self
    }
}

/// An invoice sent to the provider.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct EInvoice {
    /// ID of the document in this system: the provider de-duplicates by this value (resending the same
    /// invoice).
    pub document_id: Uuid,
    pub kind: EInvoiceKind,
    pub seller: Party,
    /// Seller issued on behalf of when there is an authorization (the issuing party is `seller`).
    pub on_behalf_of: Option<Party>,
    pub buyer: Party,
    /// Series symbol, e.g. `1C26TAA`.
    pub series: String,
    /// Internal number; may be omitted when the provider assigns numbers.
    pub number: Option<i64>,
    pub issue_date: Date,
    pub currency: Currency,
    /// Exchange rate to Vietnamese dong (1 unit of `currency` = this many dong): required, and more than zero, when
    /// the currency is not VND; `None` for VND.
    pub exchange_rate: Option<crate::values::decimal::Decimal>,
    pub lines: Vec<EInvoiceLine>,
    pub totals: Vec<EInvoiceTaxTotal>,
    pub related: Option<RelatedInvoice>,
    pub payment_method: String,
}

impl EInvoice {
    /// An invoice with no series and no lines yet: add them with [`series`](Self::series), [`lines`](Self::lines).
    pub fn new(
        document_id: Uuid,
        kind: EInvoiceKind,
        seller: Party,
        buyer: Party,
        issue_date: Date,
        currency: Currency,
    ) -> Self {
        EInvoice {
            document_id,
            kind,
            seller,
            on_behalf_of: None,
            buyer,
            series: String::new(),
            number: None,
            issue_date,
            currency,
            exchange_rate: None,
            lines: Vec::new(),
            totals: Vec::new(),
            related: None,
            payment_method: "TM/CK".to_owned(),
        }
    }

    #[must_use]
    pub fn series(mut self, series: impl Into<String>, number: Option<i64>) -> Self {
        self.series = series.into();
        self.number = number;
        self
    }

    #[must_use]
    pub fn lines(mut self, lines: Vec<EInvoiceLine>, totals: Vec<EInvoiceTaxTotal>) -> Self {
        self.lines = lines;
        self.totals = totals;
        self
    }

    /// Sets the exchange rate to Vietnamese dong (see [`EInvoice::exchange_rate`]).
    #[must_use]
    pub fn exchange_rate(mut self, rate: Option<crate::values::decimal::Decimal>) -> Self {
        self.exchange_rate = rate;
        self
    }

    /// Checks the invoice before it goes to a provider, reporting every problem at once (`validation_failed`, 422,
    /// one field error per problem): at least one line (an adjustment that only corrects information may have none),
    /// every amount in the invoice currency and not negative (see
    /// [`EInvoiceLine`]), each line's `total = net + tax`, the quantity a decimal number not below zero, the exchange
    /// rate present and above zero exactly when the currency is not VND. A provider calls it first so a wrong invoice is refused here, not by the tax authority.
    pub fn check(&self) -> Result<(), Error> {
        use crate::error::FieldError;
        let mut problems = Vec::new();
        for (index, line) in self.lines.iter().enumerate() {
            let at = |name: &str| format!("lines[{index}].{name}");
            for (name, amount) in [
                ("unit_price", line.unit_price),
                ("discount", line.discount),
                ("net", line.net),
                ("tax", line.tax),
                ("total", line.total),
            ] {
                if amount.currency() != self.currency {
                    problems.push(FieldError::new(
                        at(name),
                        "currency",
                        "must be in the currency of the invoice",
                    ));
                } else if amount.is_negative() {
                    problems.push(FieldError::new(
                        at(name),
                        "negative",
                        "must not be negative: an adjustment states its direction, amounts are sizes",
                    ));
                }
            }
            match crate::values::decimal::parse(&line.quantity) {
                Ok(quantity) if quantity.is_sign_negative() && !quantity.is_zero() => {
                    problems.push(FieldError::new(
                        at("quantity"),
                        "negative",
                        "must not be negative: an adjustment states its direction, amounts are sizes",
                    ));
                }
                Ok(_) => {}
                Err(_) => problems.push(FieldError::new(
                    at("quantity"),
                    "invalid",
                    "must be a decimal number like \"1.5\"",
                )),
            }
            if line.net.checked_add(line.tax).ok() != Some(line.total) {
                problems.push(FieldError::new(at("total"), "mismatch", "must equal net plus tax"));
            }
            if let Ok(quantity) = crate::values::decimal::parse(&line.quantity)
                && net_of(line.unit_price, quantity, line.discount) != Some(line.net)
            {
                problems.push(FieldError::new(
                    at("net"),
                    "mismatch",
                    "must equal the unit price times the quantity, less the discount",
                ));
            }
        }
        // Điều chỉnh chỉ sửa thông tin (tên, địa chỉ… — chỉ có dòng ghi chú) không có dòng tiền nào.
        let adjustment =
            self.related.as_ref().is_some_and(|related| related.relation == Relation::Adjustment);
        if self.lines.is_empty() && !adjustment {
            problems.push(FieldError::new("lines", "required", "must have at least one line"));
        }
        // Tổng theo thuế suất (nếu có) khớp tổng các dòng cùng thuế suất và cùng cờ "không kê khai".
        for (index, total) in self.totals.iter().enumerate() {
            let lines = self.lines.iter().filter(|line| {
                line.rate_percent == total.rate_percent && line.not_declared == total.not_declared
            });
            let sum = |pick: fn(&EInvoiceLine) -> Money| {
                lines.clone().try_fold(Money::zero(self.currency), |sum, line| {
                    sum.checked_add(pick(line)).ok()
                })
            };
            for (name, amount, expected) in
                [("net", total.net, sum(|line| line.net)), ("tax", total.tax, sum(|line| line.tax))]
            {
                if expected != Some(amount) {
                    problems.push(FieldError::new(
                        format!("totals[{index}].{name}"),
                        "mismatch",
                        "must equal the sum of the lines of this tax rate",
                    ));
                }
            }
        }
        match (self.currency == Currency::VND, self.exchange_rate) {
            (true, None) | (false, Some(_)) => {}
            (true, Some(_)) => problems.push(FieldError::new(
                "exchange_rate",
                "not_allowed",
                "must be empty for an invoice in Vietnamese dong",
            )),
            (false, None) => problems.push(FieldError::new(
                "exchange_rate",
                "required",
                "is required for an invoice in a foreign currency",
            )),
        }
        if let Some(rate) = self.exchange_rate
            && (rate.is_sign_negative() || rate.is_zero())
        {
            problems.push(FieldError::new("exchange_rate", "invalid", "must be more than zero"));
        }
        if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
    }

    #[must_use]
    pub fn on_behalf_of(mut self, party: Option<Party>) -> Self {
        self.on_behalf_of = party;
        self
    }

    #[must_use]
    pub fn related(mut self, related: Option<RelatedInvoice>) -> Self {
        self.related = related;
        self
    }
}

/// An invoice the provider has accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct IssuedEInvoice {
    pub provider_ref: String,
    /// Number assigned by the provider (when `assigns_numbers`).
    pub number: Option<i64>,
    /// Tax authority code, if available immediately.
    pub authority_code: Option<String>,
    /// Lookup code for the buyer.
    pub lookup_code: Option<String>,
}

impl IssuedEInvoice {
    pub fn new(provider_ref: impl Into<String>) -> Self {
        IssuedEInvoice {
            provider_ref: provider_ref.into(),
            number: None,
            authority_code: None,
            lookup_code: None,
        }
    }

    #[must_use]
    pub fn lookup_code(mut self, code: impl Into<String>) -> Self {
        self.lookup_code = Some(code.into());
        self
    }

    #[must_use]
    pub fn number(mut self, number: Option<i64>) -> Self {
        self.number = number;
        self
    }
}

/// Status at the tax authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EInvoiceStatus {
    Pending,
    Accepted {
        authority_code: Option<String>,
        /// Invoice number assigned by the provider, when the provider assigns numbers itself and only learns
        /// the number once accepted (`None`: none, or already returned in [`IssuedEInvoice::number`]). This
        /// is the legally valid number for tax purposes; `invoices` stores it and returns it together with
        /// the tax authority code.
        number: Option<i64>,
    },
    Rejected {
        reason: String,
    },
}

/// Cancels / reports an error on an invoice.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct EInvoiceCancel {
    pub provider_ref: String,
    pub reason: String,
}

impl EInvoiceCancel {
    pub fn new(provider_ref: impl Into<String>, reason: impl Into<String>) -> Self {
        EInvoiceCancel { provider_ref: provider_ref.into(), reason: reason.into() }
    }
}

/// Download format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum EInvoiceFormat {
    Xml,
    Pdf,
}

/// An e-invoice provider.
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait EInvoiceProvider: Send + Sync {
    /// Stable name (`vnpt`, `fake`, ...): written on the document series.
    fn provider(&self) -> &'static str;

    fn capabilities(&self) -> EInvoiceCapabilities;

    /// Sends an invoice. Resending the same `document_id` (after a rejection and a fix) reuses the same number.
    async fn issue(&self, tenant: TenantId, invoice: &EInvoice) -> Result<IssuedEInvoice, Error>;

    async fn status(&self, tenant: TenantId, provider_ref: &str) -> Result<EInvoiceStatus, Error>;

    async fn cancel(&self, tenant: TenantId, request: &EInvoiceCancel) -> Result<(), Error>;

    async fn download(
        &self,
        tenant: TenantId,
        provider_ref: &str,
        format: EInvoiceFormat,
    ) -> Result<bytes::Bytes, Error>;
}

/// `einvoice.provider_unavailable` (503).
pub fn provider_unavailable() -> Error {
    Error::unavailable(
        "einvoice.provider_unavailable",
        "The e-invoice provider is not answering. Try again later.",
    )
}

/// `einvoice.rejected` (422): the provider / tax authority rejected it.
pub fn rejected(reason: impl ToString) -> Error {
    Error::new(
        ErrorKind::Validation,
        "einvoice.rejected",
        "The invoice was refused: {reason}. Fix it and send it again with the same number.",
    )
    .with_param("reason", reason)
}

/// `einvoice.not_supported` (422).
pub fn not_supported(provider: &str) -> Error {
    Error::new(
        ErrorKind::Validation,
        "einvoice.not_supported",
        "The provider `{provider}` does not support this kind of invoice.",
    )
    .with_param("provider", provider)
}

/// `unit_price × quantity`, rounded half away from zero to the smallest unit, less `discount`; `None` on overflow or
/// different currencies.
fn net_of(
    unit_price: Money,
    quantity: crate::values::decimal::Decimal,
    discount: Money,
) -> Option<Money> {
    let gross = crate::values::decimal::Decimal::from(unit_price.minor())
        .checked_mul(quantity)?
        .round_dp_with_strategy(0, rust_decimal::RoundingStrategy::MidpointAwayFromZero);
    let gross = Money::new(i64::try_from(gross.mantissa()).ok()?, unit_price.currency());
    gross.checked_sub(discount).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vnd(minor: i64) -> Money {
        Money::new(minor, Currency::VND)
    }

    fn invoice(lines: Vec<EInvoiceLine>) -> EInvoice {
        let date = "2026-12-01".parse().unwrap();
        EInvoice::new(
            Uuid::now_v7(),
            EInvoiceKind::Vat,
            Party::new("A"),
            Party::new("B"),
            date,
            Currency::VND,
        )
        .lines(lines, Vec::new())
    }

    fn codes(error: &Error) -> Vec<(String, String)> {
        error.fields().iter().map(|field| (field.field.clone(), field.code.clone())).collect()
    }

    // Số tiền trên dòng là độ lớn: chiết khấu đi riêng (không phải suy từ đơn giá × số lượng), dòng âm bị từ chối
    // trước khi tới nhà cung cấp; tỉ giá bắt buộc khi ngoại tệ.
    #[test]
    fn kiem_hoa_don_truoc_khi_gui() {
        // 3 × 9 092 = 27 276, chiết khấu 1 → 27 275 trước thuế, thuế 10% 2 728.
        let line = EInvoiceLine::new(1, "A", "3", vnd(9_092), vnd(27_275), vnd(2_728))
            .unwrap()
            .discount(vnd(1));
        assert_eq!(line.discount, vnd(1));
        assert_eq!(line.total, vnd(30_003));
        assert!(invoice(vec![line.clone()]).check().is_ok());

        let negative =
            EInvoiceLine::new(1, "A", "-2", vnd(100_000), vnd(-190_000), vnd(-19_000)).unwrap();
        let error = invoice(vec![negative]).check().unwrap_err();
        let found = codes(&error);
        for field in ["lines[0].quantity", "lines[0].net", "lines[0].tax", "lines[0].total"] {
            assert!(
                found.contains(&(field.to_owned(), "negative".to_owned())),
                "{field}: {found:?}"
            );
        }

        let mut wrong = line.clone();
        wrong.total = vnd(1);
        assert_eq!(
            codes(&invoice(vec![wrong]).check().unwrap_err()),
            [("lines[0].total".to_owned(), "mismatch".to_owned())]
        );
        assert_eq!(
            codes(&invoice(Vec::new()).check().unwrap_err()),
            [("lines".to_owned(), "required".to_owned())]
        );
        // Điều chỉnh chỉ sửa thông tin: không có dòng tiền nào vẫn hợp lệ.
        let date = "2026-11-20".parse().unwrap();
        let info = invoice(Vec::new()).related(Some(RelatedInvoice::new(
            Relation::Adjustment,
            "1C26TAA",
            1,
            date,
        )));
        assert!(info.check().is_ok());

        let usd = |minor| Money::new(minor, Currency::USD);
        let foreign = EInvoiceLine::new(1, "A", "1", usd(1_000), usd(1_000), usd(100)).unwrap();
        let mut abroad = invoice(vec![foreign]);
        abroad.currency = Currency::USD;
        assert_eq!(
            codes(&abroad.clone().check().unwrap_err()),
            [("exchange_rate".to_owned(), "required".to_owned())]
        );
        let rate = crate::values::decimal::parse("25345.5").unwrap();
        assert!(abroad.clone().exchange_rate(Some(rate)).check().is_ok());
        let zero = crate::values::decimal::parse("0").unwrap();
        assert_eq!(
            codes(&abroad.exchange_rate(Some(zero)).check().unwrap_err()),
            [("exchange_rate".to_owned(), "invalid".to_owned())]
        );
        // Dòng khác loại tiền với hoá đơn.
        let mixed = EInvoiceLine::new(1, "A", "1", usd(1), vnd(1), vnd(0)).unwrap();
        assert!(
            codes(&invoice(vec![mixed]).check().unwrap_err())
                .contains(&("lines[0].unit_price".to_owned(), "currency".to_owned()))
        );
    }

    // Tổng của dòng không bao giờ sai ngầm: khác loại tiền hay tràn là lỗi (trước đây thành total = net).
    #[test]
    fn dong_tong_khong_sai_ngam() {
        let usd = Money::new(1, Currency::USD);
        assert!(EInvoiceLine::new(1, "A", "1", vnd(1), vnd(1), usd).is_err());
        assert!(EInvoiceLine::new(1, "A", "1", vnd(1), vnd(i64::MAX), vnd(1)).is_err());
    }

    // net = đơn giá × số lượng (làm tròn nửa xa 0) − chiết khấu; tổng theo thuế suất khớp các dòng; hướng điều chỉnh
    // theo dòng, mặc định tăng.
    #[test]
    fn net_tong_thue_suat_va_huong_theo_dong() {
        // 1,5 × 10 001 = 15 001,5 → 15 002; chiết khấu 2 → 15 000.
        let line = EInvoiceLine::new(1, "A", "1.5", vnd(10_001), vnd(15_000), vnd(1_500)).unwrap();
        assert_eq!(line.adjustment, AdjustmentDirection::Increase);
        assert_eq!(
            codes(&invoice(vec![line.clone()]).check().unwrap_err()),
            [("lines[0].net".to_owned(), "mismatch".to_owned())]
        );
        let rate = Some("10".to_owned());
        let line = line
            .discount(vnd(2))
            .adjustment(AdjustmentDirection::Decrease)
            .rate_percent(rate.clone());
        assert_eq!(line.adjustment.as_str(), "decrease");
        let other = EInvoiceLine::new(2, "B", "1", vnd(5_000), vnd(5_000), vnd(500))
            .unwrap()
            .rate_percent(rate.clone());
        let lines = vec![line, other];
        let good = vec![EInvoiceTaxTotal::new(rate.clone(), vnd(20_000), vnd(2_000))];
        assert!(invoice(Vec::new()).lines(lines.clone(), good).check().is_ok());
        let bad = vec![EInvoiceTaxTotal::new(rate, vnd(20_000), vnd(1_999))];
        assert_eq!(
            codes(&invoice(Vec::new()).lines(lines, bad).check().unwrap_err()),
            [("totals[0].tax".to_owned(), "mismatch".to_owned())]
        );
    }
}
