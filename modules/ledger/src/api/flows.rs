//! Cash-flow types of the ledger contract (moved out of `api.rs` by responsibility, code unchanged):
//! flow modes, settlements, holds, payouts and transfer collections. Re-exported from `api`.

use super::*;

/// How money flows for a unit (the platform never holds buyers' money).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
#[schema(as = LedgerFlowMode)]
pub enum FlowMode {
    /// The seller collects into its own partner or bank account; entries go to the seller's book.
    SelfCollect,
    /// A licensed partner collects on behalf of the marketplace and pays the sellers out; entries go
    /// to the marketplace book, the seller's share is held until the return window ends.
    PartnerCollect,
    /// The payment partner splits the money at payment time; the marketplace book records only its
    /// share (fee and withholding), nothing is held.
    SplitAtGateway,
}

impl FlowMode {
    pub fn as_str(self) -> &'static str {
        match self {
            FlowMode::SelfCollect => "self_collect",
            FlowMode::PartnerCollect => "partner_collect",
            FlowMode::SplitAtGateway => "split_at_gateway",
        }
    }

    pub fn parse(raw: &str) -> Option<FlowMode> {
        match raw {
            "self_collect" => Some(FlowMode::SelfCollect),
            "partner_collect" => Some(FlowMode::PartnerCollect),
            "split_at_gateway" => Some(FlowMode::SplitAtGateway),
            _ => None,
        }
    }
}

/// Where cash on delivery goes: never to the marketplace operator's own account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
#[schema(as = LedgerCodRemittance)]
pub enum CodRemittance {
    /// The carrier pays the cash into the licensed partner's collection account.
    PartnerCollection,
    /// The carrier pays the seller directly; fees and withholding become a debt of the seller
    /// (`receivable.seller`).
    SellerDirect,
}

impl CodRemittance {
    pub fn as_str(self) -> &'static str {
        match self {
            CodRemittance::PartnerCollection => "partner_collection",
            CodRemittance::SellerDirect => "seller_direct",
        }
    }

    pub fn parse(raw: &str) -> Option<CodRemittance> {
        match raw {
            "partner_collection" => Some(CodRemittance::PartnerCollection),
            "seller_direct" => Some(CodRemittance::SellerDirect),
            _ => None,
        }
    }
}

/// The money-flow settings in force for a unit (set on it or inherited from the nearest unit above).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[schema(as = LedgerFlowSettings)]
#[non_exhaustive]
pub struct FlowSettings {
    /// The unit asked about.
    pub org_id: Uuid,
    /// The unit the settings are set on (its book gets the entries in the collect and split
    /// modes); `null` when nothing is set and the defaults apply.
    pub source_org_id: Option<Uuid>,
    pub mode: FlowMode,
    /// Payment partner used in the collect and split modes.
    pub payment_provider: Option<String>,
    /// Partner that pays the sellers out (collect mode).
    pub payout_provider: Option<String>,
    /// Days the seller's share is held after the money comes in (return window), 0 to 365.
    pub hold_days: i32,
    pub cod_remittance: CodRemittance,
    /// The settings come from a unit above.
    pub inherited: bool,
    pub updated_at: Option<Timestamp>,
}

/// Money route of a collection / refund.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Collection {
    /// Through payment gateway `provider` (the partner's `clearing.gateway` account).
    Gateway { provider: String },
    /// Cash collected on delivery (COD) through shipping carrier `carrier`.
    Cod { carrier: String },
    /// Bank transfer into the seller's / tenant's bank account (self-collect mode).
    BankTransfer { bank_account: Uuid },
}

/// Amounts of a sale: `gross` = `net` + `vat` (tax computed by `TaxEngine`, outside the ledger).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SaleAmounts {
    pub gross: Money,
    pub net: Money,
    pub vat: Money,
}

impl SaleAmounts {
    pub fn new(gross: Money, net: Money, vat: Money) -> Self {
        SaleAmounts { gross, net, vat }
    }
}

/// A cash-flow task; each task produces (at most) one entry according to the seller's mode.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FlowEvent {
    /// Money of a sale has arrived. Split-at-gateway mode: `operator_share` is the portion the gateway splits
    /// to the marketplace (required).
    Collected { amounts: SaleAmounts, via: Collection, operator_share: Option<Money> },
    /// Marketplace fee `fee` (including the fee's VAT `vat` — kept separate in the ledger and the fee invoice).
    FeeCharged { fee: Money, vat: Money },
    /// Withholding and paying tax on the seller's behalf on revenue `revenue` (Decree 117/2025/ND-CP until
    /// 2026-06-30, Decree 252/2026/ND-CP from 2026-07-01 — verify against the original text): the ledger asks
    /// `TaxEngine`; only household / individual businesses are withheld, businesses self-declare (no entry
    /// produced). The ledger adds `revenue` to the seller's yearly total on the book and applies a PIT reduction the
    /// engine offers only while that total stays within its cap (see [`Settled::withholding_year`]). `business_line`: `goods`, `services`, `production_transport`, `other`, `digital_content`.
    /// Vietnam: `revenue` is revenue under Decree 68/2026/ND-CP Article 5 clause 1 — the full price with surcharges,
    /// payment discounts and sales support, without trade discounts, price reductions or returned goods, and with
    /// the marketplace fee not deducted. It counts toward the calendar year of the settlement's effective date;
    /// set that date to the day goods change hands or a service is completed (Article 5 clause 3) when it differs.
    TaxWithheld { revenue: Money, business_line: String },
    /// Refund to the buyer. Before the return window ends: reduces the held amount. Split-at-gateway mode:
    /// `amounts.gross` is the portion returned out of the marketplace's share.
    Refunded { amounts: SaleAmounts, via: Collection },
    /// Payment partner fee.
    GatewayFeeCharged { provider: String, fee: Money },
}

/// A cash-flow task sent to [`Ledger::settle`]. `reference` is unique per (tenant,
/// `source_module`) — it shares one namespace with [`Ledger::post`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Settlement {
    /// Seller (branch); the mode is read from this branch's settings or the nearest ancestor branch's.
    pub seller: OrgId,
    pub event: FlowEvent,
    pub source_module: String,
    /// Source document (order…): the held amount is attached to it.
    pub source_id: String,
    pub reference: String,
    /// Empty: today in the ledger's time zone.
    pub effective_date: Option<Date>,
}

impl Settlement {
    pub fn new(
        seller: OrgId,
        event: FlowEvent,
        source_module: impl Into<String>,
        source_id: impl Into<String>,
        reference: impl Into<String>,
    ) -> Self {
        Settlement {
            seller,
            event,
            source_module: source_module.into(),
            source_id: source_id.into(),
            reference: reference.into(),
            effective_date: None,
        }
    }

    #[must_use]
    pub fn on(mut self, day: Date) -> Self {
        self.effective_date = Some(day);
        self
    }
}

/// Result of [`Ledger::settle`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Settled {
    pub mode: FlowMode,
    /// Branch of the ledger that receives the entry (the seller in self-collect mode, the marketplace in the other two).
    pub book_org: OrgId,
    /// `None`: this task produces no entry (e.g. withholding on behalf of a business seller).
    pub entry: Option<Entry>,
    /// The held amount of the sale, after this task.
    pub hold: Option<Hold>,
    /// For a [`FlowEvent::TaxWithheld`] that produced an entry: the seller's withholding totals for the year on this
    /// book, this task included (to declare reductions and to tell the seller when the cap is passed).
    pub withholding_year: Option<WithholdingYear>,
}

/// A seller's revenue withheld on one book in one calendar year, and the PIT reductions granted on it (Vietnam: 30%
/// while the revenue stays at most 10 billion VND — Resolution 43/2026/QH16, Decree 398/2026/ND-CP).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct WithholdingYear {
    pub year: i32,
    /// Revenue withheld this year, this task included (in the currency of the year's first withholding).
    pub revenue: Money,
    /// PIT reductions granted this year, this task included. Once the revenue goes above the cap the seller pays
    /// these back in their own declaration.
    pub reduced: Money,
    /// PIT reduction granted on this task (zero when none).
    pub reduced_now: Money,
    /// `true`: the real yearly revenue is unknown — the seller already had withholding entries this year before the
    /// ledger started counting it (data from before an upgrade), or had revenue in another currency — so no reduction
    /// is granted for the rest of the year (withheld in full; the seller claims the reduction in their own
    /// declaration).
    pub revenue_unknown: bool,
}

/// The seller's share of a sale held until the return window ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[schema(as = LedgerHold)]
#[non_exhaustive]
pub struct Hold {
    pub id: Uuid,
    pub book_id: Uuid,
    /// The unit of the book (the marketplace).
    pub org_id: Uuid,
    pub seller_org_id: Uuid,
    /// Still held: the sale minus fees, withholding and refunds so far.
    pub amount: Money,
    /// Held when the money came in.
    pub original: Money,
    /// When the job moves the money to the seller's available balance.
    pub release_at: Timestamp,
    /// `held` or `released`.
    pub status: String,
    pub source_module: String,
    pub source_id: String,
    /// The entry that moved the money to the available balance.
    pub release_entry_id: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A payout of a seller's available balance through the payout partner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[schema(as = LedgerPayout)]
#[non_exhaustive]
pub struct Payout {
    pub id: Uuid,
    pub book_id: Uuid,
    /// The unit of the book (the marketplace).
    pub org_id: Uuid,
    /// The seller paid.
    pub payee_org_id: Uuid,
    pub amount: Money,
    pub provider: String,
    pub provider_ref: Option<String>,
    /// `pending` (the partner has not answered yet; send the same request again), `sent` (the
    /// partner is working on it), `succeeded` or `failed` (the money is back on the seller's
    /// available balance).
    pub status: String,
    pub failure_reason: Option<String>,
    pub description: String,
    pub reference: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A payout of a seller's available balance. `reference` is unique per tenant.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct NewPayout {
    pub payee: OrgId,
    pub amount: Money,
    /// Short text (at most 140 characters), no personal data.
    pub description: String,
    pub reference: String,
}

impl NewPayout {
    pub fn new(
        payee: OrgId,
        amount: Money,
        description: impl Into<String>,
        reference: impl Into<String>,
    ) -> Self {
        NewPayout { payee, amount, description: description.into(), reference: reference.into() }
    }
}

/// A collection by VietQR bank transfer into the receiving branch's bank account (self-collect mode).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct NewTransferPayment {
    pub org: OrgId,
    /// Receiving account; empty when the branch has only one account in use.
    pub bank_account: Option<Uuid>,
    /// VND only.
    pub amount: Money,
    pub description: String,
    pub source_module: String,
    pub source_id: Option<String>,
    pub reference: String,
    /// Latest moment the transfer may arrive: see [`NewPayment::expires_by`].
    pub expires_by: Option<Timestamp>,
}

impl NewTransferPayment {
    pub fn new(
        org: OrgId,
        amount: Money,
        description: impl Into<String>,
        source_module: impl Into<String>,
        reference: impl Into<String>,
    ) -> Self {
        NewTransferPayment {
            org,
            bank_account: None,
            amount,
            description: description.into(),
            source_module: source_module.into(),
            source_id: None,
            reference: reference.into(),
            expires_by: None,
        }
    }

    /// See [`NewTransferPayment::expires_by`].
    #[must_use]
    pub fn expires_by(mut self, at: Timestamp) -> Self {
        self.expires_by = Some(at);
        self
    }

    #[must_use]
    pub fn bank_account(mut self, id: Uuid) -> Self {
        self.bank_account = Some(id);
        self
    }

    #[must_use]
    pub fn source_id(mut self, id: impl Into<String>) -> Self {
        self.source_id = Some(id.into());
        self
    }
}
