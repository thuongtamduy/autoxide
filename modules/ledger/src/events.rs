//! Event module `ledger` phát. Payload chỉ ID, số tiền, ngày — không tên, email, số điện thoại.

use autoxide_kernel::event::{Event, EventInfo};
use serde::Serialize;
use serde_json::Value;

pub(crate) const ENTRY_POSTED: EventInfo = EventInfo::new(
    "ledger.entry_posted",
    "An entry was posted (`entry_id`, `book_id`, `org_id`, `effective_date`, `source_module`, \
     `source_kind`, `source_id`, `reference`, `total`, `lines` — each `purpose`, `side`, `amount`).",
).about_unit();

pub(crate) const ENTRY_REVERSED: EventInfo = EventInfo::new(
    "ledger.entry_reversed",
    "An entry was reversed (`entry_id` of the reversal, `reversed_entry_id`, `book_id`, `org_id`, \
     `effective_date`, `lines` — each `purpose`, `side`, `amount`).",
)
.about_unit();

pub(crate) const PERIOD_CLOSED: EventInfo = EventInfo::new(
    "ledger.period_closed",
    "An accounting period was closed (`period_id`, `book_id`, `org_id`, `starts_on`, `ends_on`).",
)
.about_unit();

#[derive(Debug, Serialize)]
pub(crate) struct EntryPosted(pub Value);

impl Event for EntryPosted {
    const NAME: &'static str = "ledger.entry_posted";
}

#[derive(Debug, Serialize)]
pub(crate) struct EntryReversed(pub Value);

impl Event for EntryReversed {
    const NAME: &'static str = "ledger.entry_reversed";
}

#[derive(Debug, Serialize)]
pub(crate) struct PeriodClosed(pub Value);

impl Event for PeriodClosed {
    const NAME: &'static str = "ledger.period_closed";
}

pub(crate) const PAYMENT_CREATED: EventInfo = EventInfo::new(
    "ledger.payment_created",
    "A payment was created (`payment_id`, `org_id`, `provider`, `amount`, `source_module`, \
     `source_id`, `reference`).",
)
.about_unit();

pub(crate) const PAYMENT_SUCCEEDED: EventInfo = EventInfo::new(
    "ledger.payment_succeeded",
    "The partner collected a payment (`payment_id`, `org_id`, `provider`, `provider_ref`, `amount`, \
     `source_module`, `source_id`, `reference`).",
).about_unit();

pub(crate) const PAYMENT_FAILED: EventInfo = EventInfo::new(
    "ledger.payment_failed",
    "A payment failed or expired (`payment_id`, `org_id`, `reason`, `source_module`, `source_id`, \
     `reference`).",
)
.about_unit();

pub(crate) const PAYMENT_REFUNDED: EventInfo = EventInfo::new(
    "ledger.payment_refunded",
    "A refund was paid back (`payment_id`, `org_id`, `refund_id`, `amount`, `source_module`, `source_id`).",
).about_unit();

pub(crate) const EXCEPTION_OPENED: EventInfo = EventInfo::new(
    "ledger.exception_opened",
    "A difference needs a person (`exception_id`, `kind`, `subject`).",
)
.about_tenant();

pub(crate) const EXCEPTION_RESOLVED: EventInfo = EventInfo::new(
    "ledger.exception_resolved",
    "A difference was resolved (`exception_id`, `kind`, `subject`, `resolution`).",
)
.about_tenant();

pub(crate) const PAYOUT_SENT: EventInfo = EventInfo::new(
    "ledger.payout_sent",
    "The payout partner paid a seller (`payout_id`, `org_id`, `payee_org_id`, `amount`, `provider`).",
).about_unit();

pub(crate) const PAYOUT_FAILED: EventInfo = EventInfo::new(
    "ledger.payout_failed",
    "The payout partner refused a payout; the amount is back on the seller's available balance \
     (`payout_id`, `org_id`, `payee_org_id`, `amount`, `provider`, `reason`).",
)
.about_unit();

pub(crate) const HOLD_RELEASED: EventInfo = EventInfo::new(
    "ledger.hold_released",
    "Held seller money became available (`hold_id`, `org_id`, `seller_org_id`, `amount`, \
     `source_module`, `source_id`).",
)
.about_unit();

/// Một kiểu event (thân JSON) cho mỗi tên.
macro_rules! event {
    ($kind:ident, $name:literal) => {
        #[derive(Debug, Serialize)]
        pub(crate) struct $kind(pub Value);

        impl Event for $kind {
            const NAME: &'static str = $name;
        }
    };
}

event!(PaymentCreated, "ledger.payment_created");
event!(PaymentSucceeded, "ledger.payment_succeeded");
event!(PaymentFailed, "ledger.payment_failed");
event!(PaymentRefunded, "ledger.payment_refunded");
event!(ExceptionOpened, "ledger.exception_opened");
event!(ExceptionResolved, "ledger.exception_resolved");
event!(PayoutSent, "ledger.payout_sent");
event!(PayoutFailed, "ledger.payout_failed");
event!(HoldReleased, "ledger.hold_released");

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        ENTRY_POSTED,
        ENTRY_REVERSED,
        PERIOD_CLOSED,
        PAYMENT_CREATED,
        PAYMENT_SUCCEEDED,
        PAYMENT_FAILED,
        PAYMENT_REFUNDED,
        EXCEPTION_OPENED,
        EXCEPTION_RESOLVED,
        PAYOUT_SENT,
        PAYOUT_FAILED,
        HOLD_RELEASED,
    ]
}

/// Số liệu cho báo cáo gộp (bước 38): doanh thu theo mục đích tài khoản `revenue.*` và thuế GTGT
/// đầu ra — bên có trừ bên nợ, nên bút toán đảo ra số âm.
pub(crate) const REVENUE: autoxide_kernel::unstable::report::FactKind =
    autoxide_kernel::unstable::report::FactKind::new(
        "ledger.revenue",
        "Revenue posted to `revenue.*` accounts (credits minus debits, so reversals count negative), \
     in the currency of each entry; dimension `purpose` is the account purpose (e.g. \
     `revenue.sales`).",
        autoxide_kernel::unstable::report::Measure::Amount,
        &["purpose"],
    );

pub(crate) const TAX_OUTPUT: autoxide_kernel::unstable::report::FactKind =
    autoxide_kernel::unstable::report::FactKind::new(
        "ledger.tax_output",
        "Output VAT posted to `tax.vat_output` (credits minus debits), in the currency of each \
         entry.",
        autoxide_kernel::unstable::report::Measure::Amount,
        &[],
    );

pub(crate) fn facts() -> Vec<autoxide_kernel::unstable::report::FactSource> {
    use autoxide_kernel::unstable::report::FactSource;
    vec![
        FactSource::new(ENTRY_POSTED.name(), vec![REVENUE, TAX_OUTPUT], entry_facts),
        FactSource::new(ENTRY_REVERSED.name(), vec![REVENUE, TAX_OUTPUT], entry_facts),
    ]
}

/// Bút toán ghi / đảo → một số liệu doanh thu cho mỗi mục đích `revenue.*`, một số liệu thuế đầu
/// ra; mục đích có tổng bằng 0 thì không sinh số liệu.
pub(crate) fn entry_facts(
    event: &autoxide_kernel::event::Delivered,
) -> Result<Vec<autoxide_kernel::unstable::report::Fact>, autoxide_kernel::error::Error> {
    use autoxide_kernel::money::Money;
    use autoxide_kernel::unstable::report::{Fact, org_field};
    use std::collections::BTreeMap;
    let org = org_field(&event.payload);
    let lines = event.payload.get("lines").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut sums: BTreeMap<String, Money> = BTreeMap::new();
    for line in lines {
        let purpose = line.get("purpose").and_then(Value::as_str).unwrap_or_default();
        if !purpose.starts_with("revenue.") && purpose != "tax.vat_output" {
            continue;
        }
        let Some(amount) = autoxide_kernel::unstable::report::money_field(&line, "amount")? else {
            continue;
        };
        let signed = match line.get("side").and_then(Value::as_str) {
            Some("credit") => amount,
            _ => amount.checked_neg()?,
        };
        let slot = sums.entry(purpose.to_owned()).or_insert(Money::zero(amount.currency()));
        *slot = slot.checked_add(signed)?;
    }
    Ok(sums
        .into_iter()
        .filter(|(_, amount)| !amount.is_zero())
        .map(|(purpose, amount)| {
            if purpose == "tax.vat_output" {
                Fact::new(TAX_OUTPUT.kind, event.occurred_at).org(org).amount(amount)
            } else {
                Fact::new(REVENUE.kind, event.occurred_at)
                    .org(org)
                    .amount(amount)
                    .dimension("purpose", purpose)
            }
        })
        .collect())
}
