//! Contract of the `tax` module for other modules: tax calculation for a document, withholding tax, tax
//! profiles (inherited along the organization tree) and invoice requirements. Other modules obtain it at
//! startup: `context.require::<dyn TaxEngine>()` (registered AFTER `tax`).
//!
//! Every function is read-only; do NOT call in a write transaction (it reads the control database — SQLite blocks other writes).

use autoxide_kernel::error::Error;
use autoxide_kernel::http::Schema;
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_kernel::unstable::decimal::{Decimal, DecimalString};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Who buys. Recorded in the quote snapshot. A pack rule `vat.not_declared` may depend on it: in the bundled
/// `vn` pack, from 2026-01-01 raw farm products resold by an enterprise to an `enterprise` buyer carry VAT
/// "not declared, not paid" instead of 5% (Law 149/2025/QH15). Only a buyer marked `enterprise` gets that
/// treatment: a `business` buyer of unknown kind pays the full rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
#[schema(as = TaxBuyerKind)]
pub enum BuyerKind {
    /// A person buying for their own use, or a buyer of unknown kind.
    Consumer,
    /// A business or organization with a tax code that is not known to be an `enterprise`: household
    /// business, state agency, public service unit, association…
    Business,
    /// An enterprise, cooperative or union of cooperatives (Vietnam: a 10- or 13-digit tax code of such an
    /// entity). Mark a buyer so only when this is certain: tax not charged because of it is the seller's to pay.
    Enterprise,
}

impl BuyerKind {
    /// The name used in the API and in pack rules (`consumer`, `business`, `enterprise`).
    pub fn as_str(self) -> &'static str {
        match self {
            BuyerKind::Consumer => "consumer",
            BuyerKind::Business => "business",
            BuyerKind::Enterprise => "enterprise",
        }
    }

    /// The kind named `name`, if any.
    pub fn parse(name: &str) -> Option<BuyerKind> {
        match name {
            "consumer" => Some(BuyerKind::Consumer),
            "business" => Some(BuyerKind::Business),
            "enterprise" => Some(BuyerKind::Enterprise),
            _ => None,
        }
    }
}

/// Whether the line amounts include the taxes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
#[schema(as = TaxPriceMode)]
pub enum PriceMode {
    /// Amounts include the taxes; they are split out.
    Inclusive,
    /// Amounts are before taxes; taxes are added.
    Exclusive,
}

/// Kind of invoice the seller issues.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
#[schema(as = TaxInvoiceType)]
pub enum InvoiceType {
    /// VAT invoice: VAT shown per rate (seller declares VAT by credit).
    VatInvoice,
    /// Sales invoice: no VAT shown per line (household business, direct method, exempt seller).
    SalesInvoice,
}

/// One line to tax.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[non_exhaustive]
pub struct TaxableLine {
    /// The caller's id of the line, given back in the answer.
    pub line_id: String,
    /// Tax category code, e.g. `vat.standard` (`GET /api/v1/tax/categories`).
    pub category: String,
    /// Amount of the line (after discounts), in the document currency; not negative.
    pub amount: Money,
    /// Quantity, for taxes charged per unit.
    pub quantity: Option<DecimalString>,
}

impl TaxableLine {
    pub fn new(line_id: impl Into<String>, category: impl Into<String>, amount: Money) -> Self {
        TaxableLine { line_id: line_id.into(), category: category.into(), amount, quantity: None }
    }

    pub fn with_quantity(mut self, quantity: Decimal) -> Self {
        self.quantity = Some(DecimalString(quantity));
        self
    }
}

/// What to tax.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct TaxQuoteRequest {
    /// Tax jurisdiction, e.g. `VN`.
    pub jurisdiction: String,
    /// Day the tax applies (in the seller's time zone).
    pub tax_point: Date,
    /// The selling unit: its tax profile (or the nearest one above) decides the regime.
    pub seller: OrgId,
    pub buyer_kind: BuyerKind,
    pub price_mode: PriceMode,
    pub currency: Currency,
    pub lines: Vec<TaxableLine>,
}

impl TaxQuoteRequest {
    pub fn new(
        jurisdiction: impl Into<String>,
        tax_point: Date,
        seller: OrgId,
        price_mode: PriceMode,
        currency: Currency,
        lines: Vec<TaxableLine>,
    ) -> Self {
        TaxQuoteRequest {
            jurisdiction: jurisdiction.into(),
            tax_point,
            seller,
            buyer_kind: BuyerKind::Consumer,
            price_mode,
            currency,
            lines,
        }
    }

    /// Who buys (default `consumer`).
    pub fn buyer(mut self, kind: BuyerKind) -> Self {
        self.buyer_kind = kind;
        self
    }
}

/// One tax on a line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[non_exhaustive]
pub struct TaxComponent {
    /// `vat`, `excise`, `pit`…
    #[schema(example = "vat")]
    pub tax_kind: String,
    /// Rate in percent as a decimal string, e.g. `"8"`; `"0"` for a per-unit or exempt tax.
    #[schema(example = "8")]
    pub rate_percent: String,
    /// `true`: not subject to this tax (shown as such on the invoice, not as 0%).
    pub exempt: bool,
    /// `true`: the goods are subject to this tax but the seller neither declares nor pays it on this sale
    /// (Vietnam: raw farm products resold between enterprises from 2026-01-01; "KKKNT" on the invoice). The
    /// amount is 0 and `rate_percent` is `"0"`; it is neither `exempt` nor a 0% rate.
    #[serde(default)]
    pub not_declared: bool,
    pub amount: Money,
}

/// A line with its taxes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[non_exhaustive]
pub struct TaxedLine {
    pub line_id: String,
    pub category: String,
    /// Amount before taxes.
    pub net: Money,
    pub taxes: Vec<TaxComponent>,
    /// Amount with taxes: `net` + every tax.
    pub gross: Money,
}

/// Total of one tax at one rate on the whole document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[non_exhaustive]
pub struct TaxTotal {
    pub tax_kind: String,
    pub rate_percent: String,
    pub exempt: bool,
    /// Not declared, not paid (see [`TaxComponent::not_declared`]).
    #[serde(default)]
    pub not_declared: bool,
    /// Amount the tax is computed on.
    pub base: Money,
    pub amount: Money,
}

/// Taxes of a document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Schema)]
#[non_exhaustive]
pub struct TaxQuote {
    pub lines: Vec<TaxedLine>,
    pub totals: Vec<TaxTotal>,
    pub net: Money,
    pub tax: Money,
    pub gross: Money,
    pub invoice_type: InvoiceType,
    /// The seller's regime used: `vat_credit`, `vat_direct`, `household` or `exempt`.
    #[schema(example = "vat_credit")]
    pub regime: String,
    /// What was used (rates and their ids, pack version, rounding): keep it with the document.
    #[schema(value_type = Object)]
    pub snapshot: serde_json::Value,
}

/// Tax a platform withholds from a payment to a seller (Vietnam: Decree 117/2025/ND-CP).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct WithholdingRequest {
    pub jurisdiction: String,
    pub on: Date,
    /// `marketplace` or `affiliate`.
    pub payer_kind: String,
    /// The payee's regime (`household`…); businesses declare themselves (nothing withheld).
    pub payee_regime: String,
    /// `goods`, `services`, `production_transport`, `other` or `digital_content`.
    pub business_line: String,
    pub amount: Money,
    /// The payee is a tax resident (see [`TaxProfile::tax_resident`]). `true` unless set with
    /// [`WithholdingRequest::payee_resident`]; reductions for residents only skip a non-resident.
    pub payee_resident: bool,
}

impl WithholdingRequest {
    pub fn new(
        jurisdiction: impl Into<String>,
        on: Date,
        payer_kind: impl Into<String>,
        payee_regime: impl Into<String>,
        business_line: impl Into<String>,
        amount: Money,
    ) -> Self {
        WithholdingRequest {
            jurisdiction: jurisdiction.into(),
            on,
            payer_kind: payer_kind.into(),
            payee_regime: payee_regime.into(),
            business_line: business_line.into(),
            amount,
            payee_resident: true,
        }
    }

    /// Whether the payee is a tax resident (default `true`).
    pub fn payee_resident(mut self, resident: bool) -> Self {
        self.payee_resident = resident;
        self
    }
}

/// A reduction of one withheld tax that holds only while the payee's revenue for the calendar year stays within a
/// cap (Vietnam: PIT withheld from a resident household business is reduced by 30% for the 2026 and 2027 tax years
/// while its revenue in the withholding scope is at most 10 billion VND — Resolution 43/2026/QH16, Decree
/// 398/2026/ND-CP).
///
/// The reduction applies when the payee's revenue withheld by this payer in the calendar year of the payment,
/// counting this payment, is at most `annual_revenue_cap`: then withhold the component of `tax_kind` minus
/// `amount`. A payer that does not track that revenue withholds the components in full.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[non_exhaustive]
#[schema(as = TaxWithholdingReduction)]
pub struct WithholdingReduction {
    /// The component it reduces, e.g. `pit`.
    #[schema(example = "pit")]
    pub tax_kind: String,
    /// Share of the component taken off, in percent as a decimal string.
    #[schema(example = "30")]
    pub percent: String,
    /// Amount taken off the component (rounded down: never more than `percent`).
    pub amount: Money,
    /// Highest revenue for the year, this payment included, that still gets the reduction.
    pub annual_revenue_cap: Money,
    pub legal_basis: String,
}

/// Taxes to withhold.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Schema)]
#[non_exhaustive]
pub struct WithholdingQuote {
    /// Taxes to withhold in full, before any of `reductions`.
    pub components: Vec<TaxComponent>,
    /// Sum of `components`, before any of `reductions`.
    pub total: Money,
    /// Reductions that hold while the payee's yearly revenue stays within a cap; empty when none applies.
    #[serde(default)]
    pub reductions: Vec<WithholdingReduction>,
    #[schema(value_type = Object)]
    pub snapshot: serde_json::Value,
}

/// Tax profile of an organization unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[non_exhaustive]
pub struct TaxProfile {
    /// The unit the profile is set on (the unit asked about, or the nearest one above it).
    pub org_id: Uuid,
    #[schema(example = "VN")]
    pub jurisdiction: String,
    /// Tax code: 10 or 13 digits (`0101234567-001` for a branch), or a 12-digit personal id used
    /// as tax code.
    pub tax_code: Option<String>,
    /// `vat_credit` (VAT by credit), `vat_direct` (VAT on revenue), `household` (household
    /// business) or `exempt`.
    #[schema(example = "vat_credit")]
    pub regime: String,
    /// `goods`, `services`, `production_transport`, `other`, `digital_content`.
    pub business_lines: Vec<String>,
    /// Estimated revenue a year, for thresholds (cash register invoices).
    pub annual_revenue: Option<Money>,
    /// `true` (the default): the unit (or the person behind a household business) is a tax resident. Some
    /// reductions are for residents only (Vietnam: the 30% PIT reduction of Resolution 43/2026/QH16).
    #[serde(default = "resident_by_default")]
    pub tax_resident: bool,
    pub legal_name: Option<String>,
    #[schema(value_type = Option<Object>)]
    pub address: Option<serde_json::Value>,
}

fn resident_by_default() -> bool {
    true
}

/// What the seller must do about invoices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[non_exhaustive]
pub struct InvoiceRequirements {
    /// Invoices must come from a cash register connected to the tax authority.
    pub cash_register_required: bool,
    /// Legal basis of the rule that applied.
    pub legal_basis: Option<String>,
}

/// Which invoice the seller issues for a sale, decided by the tax data of the seller's jurisdiction (see
/// [`TaxEngine::invoice_advice`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[non_exhaustive]
pub struct InvoiceAdvice {
    /// `false` when the law does not make the seller issue e-invoices (Vietnam: a household business with revenue
    /// under the threshold of rule `einvoice.not_required_below`); it may still issue them by hand. Unknown revenue
    /// counts as required.
    pub einvoice_required: bool,
    /// The invoice kind the law sets, or `None` when the seller chooses: `cash_register_invoice` for a sale at the
    /// counter when cash register invoices are required; `sales_invoice` for a seller outside the VAT credit
    /// method (`vat_direct`, `household`, `exempt`: a VAT invoice would be wrong). A kind the seller set
    /// explicitly (`orders.invoice_kind`) still wins in `orders`, with a warning in the log.
    pub kind: Option<String>,
    /// Legal basis of the rules that applied.
    pub legal_basis: Vec<String>,
}

impl InvoiceAdvice {
    /// Advice with these values (for an engine of another crate, or a fake engine in tests).
    pub fn new(einvoice_required: bool, kind: Option<String>, legal_basis: Vec<String>) -> Self {
        InvoiceAdvice { einvoice_required, kind, legal_basis }
    }
}

/// Tax engine (published by the `tax` module).
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[autoxide_kernel::async_trait]
pub trait TaxEngine: Send + Sync {
    /// Tax of a document. Errors: `tax.jurisdiction_unknown`, `tax.category_unknown`,
    /// `tax.rate_missing` (a tax rate is never guessed), `validation_failed`.
    async fn quote(
        &self,
        tenant: &TenantContext,
        request: TaxQuoteRequest,
    ) -> Result<TaxQuote, Error>;
    /// Withholding tax. A business recipient (who self-declares) is not withheld.
    async fn withholding(
        &self,
        tenant: &TenantContext,
        request: WithholdingRequest,
    ) -> Result<WithholdingQuote, Error>;
    /// Tax profile of branch `org` or of the nearest ancestor branch that has one.
    async fn profile(
        &self,
        tenant: &TenantContext,
        org: OrgId,
    ) -> Result<Option<TaxProfile>, Error>;
    /// Invoice requirement of seller `org` on date `on`.
    async fn invoice_requirements(
        &self,
        tenant: &TenantContext,
        org: OrgId,
        on: Date,
    ) -> Result<InvoiceRequirements, Error>;
    /// Whether the law of seller `org`'s tax jurisdiction forbids cancelling an e-invoice already sent to the
    /// tax authority, for an invoice dated `on` (Vietnam: since 2025-06-01 an erroneous e-invoice is fixed by an
    /// adjustment or a replacement, not cancelled). `Some(legal basis)` when it does — then cancel through an
    /// adjustment (decrease) or a replacement instead.
    ///
    /// The default implementation forbids nothing; an engine with jurisdiction rules overrides it.
    async fn einvoice_cancel_forbidden(
        &self,
        _tenant: &TenantContext,
        _org: OrgId,
        _on: Date,
    ) -> Result<Option<String>, Error> {
        Ok(None)
    }
    /// Invoice advice for a sale by seller `org` on date `on` (`at_counter`: a sale at the counter, such as a POS
    /// sale). `None` when the seller has no tax profile — the caller keeps its own default then.
    ///
    /// The default implementation returns `None`; an engine with jurisdiction rules overrides it.
    async fn invoice_advice(
        &self,
        _tenant: &TenantContext,
        _org: OrgId,
        _on: Date,
        _at_counter: bool,
    ) -> Result<Option<InvoiceAdvice>, Error> {
        Ok(None)
    }
    /// The tax date of instant `at` in tax jurisdiction `jurisdiction` (pack rule `tax_date.time_zone`), for a
    /// caller that already holds the seller's [`TaxProfile`] — saves looking the profile up again. `None`: the
    /// jurisdiction has no time zone rule; use [`TaxEngine::tax_date`] (the unit's time zone) then.
    ///
    /// The default implementation returns `None`.
    async fn tax_date_in(
        &self,
        _jurisdiction: &str,
        _at: Timestamp,
    ) -> Result<Option<Date>, Error> {
        Ok(None)
    }
    /// The tax date of instant `at` for seller `org`: the calendar day in the time zone of the seller's tax
    /// jurisdiction (pack rule `tax_date.time_zone`; Vietnam: `Asia/Ho_Chi_Minh`), else in the unit's time
    /// zone (`organizations.timezone`), else in UTC. Use it for the tax point of an order and the issue
    /// date of an invoice — never the UTC day of the instant.
    ///
    /// The default implementation returns the UTC day; an engine that knows time zones overrides it.
    async fn tax_date(
        &self,
        _tenant: &TenantContext,
        _org: OrgId,
        at: Timestamp,
    ) -> Result<Date, Error> {
        Ok(at.date_utc())
    }
}
