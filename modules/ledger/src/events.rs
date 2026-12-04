//! Event module `ledger` phát. Payload chỉ ID, số tiền, ngày — không tên, email, số điện thoại.

use autoxide_kernel::event::{Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::money::Money;
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

pub(crate) const ENTRY_POSTED: EventInfo =
    EventInfo::of::<EntryPosted>("An entry was posted.").about_unit();

pub(crate) const ENTRY_REVERSED: EventInfo = EventInfo::of::<EntryReversed>(
    "An entry was reversed; the payload describes the reversal entry.",
)
.about_unit();

pub(crate) const PERIOD_CLOSED: EventInfo =
    EventInfo::of::<PeriodClosed>("An accounting period was closed.").about_unit();

pub(crate) const PAYMENT_CREATED: EventInfo =
    EventInfo::of::<PaymentCreated>("A payment was created.").about_unit();

pub(crate) const PAYMENT_SUCCEEDED: EventInfo =
    EventInfo::of::<PaymentSucceeded>("The partner collected a payment.").about_unit();

pub(crate) const PAYMENT_FAILED: EventInfo =
    EventInfo::of::<PaymentFailed>("A payment failed or expired.").about_unit();

pub(crate) const PAYMENT_REFUNDED: EventInfo =
    EventInfo::of::<PaymentRefunded>("A refund was paid back.").about_unit();

pub(crate) const EXCEPTION_OPENED: EventInfo =
    EventInfo::of::<ExceptionOpened>("A difference needs a person.").about_tenant();

pub(crate) const EXCEPTION_RESOLVED: EventInfo =
    EventInfo::of::<ExceptionResolved>("A difference was resolved.").about_tenant();

pub(crate) const PAYOUT_SENT: EventInfo =
    EventInfo::of::<PayoutSent>("The payout partner paid a seller.").about_unit();

pub(crate) const PAYOUT_FAILED: EventInfo = EventInfo::of::<PayoutFailed>(
    "The payout partner refused a payout; the amount is back on the seller's available balance.",
)
.about_unit();

pub(crate) const HOLD_RELEASED: EventInfo =
    EventInfo::of::<HoldReleased>("Held seller money became available.").about_unit();

/// Cài `Event` cho một kiểu payload.
macro_rules! event {
    ($kind:ident, $name:literal) => {
        impl Event for $kind {
            const NAME: &'static str = $name;
        }
    };
}

/// One line of a posted or reversed entry, by account purpose.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EventLine {
    /// The purpose of the account the line hit (e.g. `revenue.sales`).
    pub purpose: String,
    /// `debit` or `credit`.
    pub side: String,
    /// The line amount.
    pub amount: Money,
}

/// Payload of `ledger.entry_posted`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryPosted {
    /// The posted entry.
    pub entry_id: Uuid,
    /// The book the entry belongs to.
    pub book_id: Uuid,
    /// The organization unit that owns the book.
    pub org_id: Uuid,
    /// The accounting date, `YYYY-MM-DD`.
    pub effective_date: String,
    /// The module that asked for the entry.
    pub source_module: String,
    /// The kind of source record.
    pub source_kind: String,
    /// The source record; `null` when there is none.
    pub source_id: Option<String>,
    /// The unique reference of the entry within `source_module`.
    pub reference: String,
    /// The sum of the debit lines.
    pub total: Money,
    /// The lines, by account purpose.
    pub lines: Vec<EventLine>,
}

/// Payload of `ledger.entry_reversed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryReversed {
    /// The reversal entry.
    pub entry_id: Uuid,
    /// The entry that was reversed.
    pub reversed_entry_id: Uuid,
    /// The book the entries belong to.
    pub book_id: Uuid,
    /// The organization unit that owns the book.
    pub org_id: Uuid,
    /// The accounting date of the reversal, `YYYY-MM-DD`.
    pub effective_date: String,
    /// The lines of the reversal, by account purpose.
    pub lines: Vec<EventLine>,
}

/// Payload of `ledger.period_closed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PeriodClosed {
    /// The closed period.
    pub period_id: Uuid,
    /// The book of the period.
    pub book_id: Uuid,
    /// The organization unit that owns the book.
    pub org_id: Uuid,
    /// First day of the period, `YYYY-MM-DD`.
    pub starts_on: String,
    /// Last day of the period, `YYYY-MM-DD`.
    pub ends_on: String,
}

/// Payload of `ledger.payment_created`. Payments made through the payment partner also state
/// `provider_ref` (`null` until the partner gives one); payments recorded from the bank do not
/// state it at all.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PaymentCreated {
    /// The payment.
    pub payment_id: Uuid,
    /// The organization unit that owns it.
    pub org_id: Uuid,
    /// The payment provider.
    pub provider: String,
    /// The partner's reference; absent when the payment was not made through the partner.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>)]
    pub provider_ref: Option<Option<String>>,
    /// The amount to collect.
    pub amount: Money,
    /// The module that asked for the payment.
    pub source_module: String,
    /// The source record; `null` when there is none.
    pub source_id: Option<String>,
    /// The unique reference of the payment.
    pub reference: String,
}

/// Payload of `ledger.payment_succeeded`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PaymentSucceeded {
    /// The payment.
    pub payment_id: Uuid,
    /// The organization unit that owns it.
    pub org_id: Uuid,
    /// The payment provider.
    pub provider: String,
    /// The partner's reference; `null` when it gave none.
    pub provider_ref: Option<String>,
    /// The amount actually collected.
    pub amount: Money,
    /// The module that asked for the payment.
    pub source_module: String,
    /// The source record; `null` when there is none.
    pub source_id: Option<String>,
    /// The unique reference of the payment.
    pub reference: String,
}

/// Payload of `ledger.payment_failed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PaymentFailed {
    /// The payment.
    pub payment_id: Uuid,
    /// The organization unit that owns it.
    pub org_id: Uuid,
    /// The payment provider.
    pub provider: String,
    /// The partner's reference; `null` when it gave none.
    pub provider_ref: Option<String>,
    /// The amount that was to be collected.
    pub amount: Money,
    /// The module that asked for the payment.
    pub source_module: String,
    /// The source record; `null` when there is none.
    pub source_id: Option<String>,
    /// The unique reference of the payment.
    pub reference: String,
    /// Why the payment did not complete (`expired` when time ran out).
    pub reason: String,
}

/// Payload of `ledger.payment_refunded`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PaymentRefunded {
    /// The refunded payment.
    pub payment_id: Uuid,
    /// The organization unit that owns it.
    pub org_id: Uuid,
    /// The refund.
    pub refund_id: Uuid,
    /// The amount paid back.
    pub amount: Money,
    /// The module that asked for the payment.
    pub source_module: String,
    /// The source record; `null` when there is none.
    pub source_id: Option<String>,
}

/// Payload of `ledger.exception_opened`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ExceptionOpened {
    /// The difference.
    pub exception_id: Uuid,
    /// The kind of difference.
    pub kind: String,
    /// What the difference is about.
    pub subject: String,
}

/// Payload of `ledger.exception_resolved`. `resolved_by` is stated when a person resolved the
/// difference and absent when the reconciliation closed it by itself.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ExceptionResolved {
    /// The difference.
    pub exception_id: Uuid,
    /// The kind of difference.
    pub kind: String,
    /// What the difference is about.
    pub subject: String,
    /// How it was resolved.
    pub resolution: String,
    /// Who resolved it (`null` when unknown); absent when the reconciliation closed it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Uuid>)]
    pub resolved_by: Option<Option<Uuid>>,
}

/// Payload of `ledger.payout_sent`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PayoutSent {
    /// The payout.
    pub payout_id: Uuid,
    /// The organization unit that pays.
    pub org_id: Uuid,
    /// The seller that is paid.
    pub payee_org_id: Uuid,
    /// The amount paid.
    pub amount: Money,
    /// The payout provider.
    pub provider: String,
}

/// Payload of `ledger.payout_failed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PayoutFailed {
    /// The payout.
    pub payout_id: Uuid,
    /// The organization unit that pays.
    pub org_id: Uuid,
    /// The seller that was to be paid.
    pub payee_org_id: Uuid,
    /// The amount that was refused.
    pub amount: Money,
    /// The payout provider.
    pub provider: String,
    /// Why the partner refused (at most 200 characters).
    pub reason: String,
}

/// Payload of `ledger.hold_released`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct HoldReleased {
    /// The hold.
    pub hold_id: Uuid,
    /// The organization unit that holds the money.
    pub org_id: Uuid,
    /// The seller whose money it is.
    pub seller_org_id: Uuid,
    /// The released amount.
    pub amount: Money,
    /// The module that asked for the hold.
    pub source_module: String,
    /// The source record.
    pub source_id: String,
}

event!(EntryPosted, "ledger.entry_posted");
event!(EntryReversed, "ledger.entry_reversed");
event!(PeriodClosed, "ledger.period_closed");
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

#[cfg(test)]
mod tests {
    use autoxide_kernel::money::Currency;
    use serde_json::json;

    use super::*;

    fn value<T: Serialize>(payload: &T) -> Value {
        serde_json::to_value(payload).unwrap()
    }

    fn vnd(minor: i64) -> Money {
        Money::new(minor, Currency::VND)
    }

    #[test]
    fn moi_event_co_schema_payload() {
        for event in all() {
            assert!(event.payload_schema().is_some(), "{} has no payload schema", event.name());
        }
    }

    /// Bút toán ghi / đảo / đóng kỳ: đúng JSON như khi còn dựng bằng `json!`.
    #[test]
    fn but_toan_giu_nguyen_json() {
        let (entry, book, org, other) =
            (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let line = || EventLine {
            purpose: "revenue.sales".to_owned(),
            side: "credit".to_owned(),
            amount: vnd(100),
        };
        let line_json = json!({"purpose": "revenue.sales", "side": "credit", "amount": {"amount": "100", "currency": "VND"}});
        let posted = EntryPosted {
            entry_id: entry,
            book_id: book,
            org_id: org,
            effective_date: "2026-01-02".to_owned(),
            source_module: "orders".to_owned(),
            source_kind: "sale".to_owned(),
            source_id: None,
            reference: "r1".to_owned(),
            total: vnd(100),
            lines: vec![line()],
        };
        assert_eq!(
            value(&posted),
            json!({"entry_id": entry, "book_id": book, "org_id": org, "effective_date": "2026-01-02",
                   "source_module": "orders", "source_kind": "sale", "source_id": null,
                   "reference": "r1", "total": {"amount": "100", "currency": "VND"}, "lines": [line_json]})
        );
        let reversed = EntryReversed {
            entry_id: entry,
            reversed_entry_id: other,
            book_id: book,
            org_id: org,
            effective_date: "2026-01-03".to_owned(),
            lines: vec![line()],
        };
        assert_eq!(
            value(&reversed),
            json!({"entry_id": entry, "reversed_entry_id": other, "book_id": book, "org_id": org,
                   "effective_date": "2026-01-03", "lines": [line_json]})
        );
        let closed = PeriodClosed {
            period_id: entry,
            book_id: book,
            org_id: org,
            starts_on: "2026-01-01".to_owned(),
            ends_on: "2026-01-31".to_owned(),
        };
        assert_eq!(
            value(&closed),
            json!({"period_id": entry, "book_id": book, "org_id": org,
                   "starts_on": "2026-01-01", "ends_on": "2026-01-31"})
        );
    }

    /// Thanh toán: `provider_ref` có thể vắng (ghi từ ngân hàng), `null` (chưa có mã đối tác) hoặc có giá trị.
    #[test]
    fn thanh_toan_giu_nguyen_json() {
        let (payment, org, refund) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let created = |provider_ref| PaymentCreated {
            payment_id: payment,
            org_id: org,
            provider: "vietqr".to_owned(),
            provider_ref,
            amount: vnd(5),
            source_module: "orders".to_owned(),
            source_id: Some("o1".to_owned()),
            reference: "r".to_owned(),
        };
        let base = json!({"payment_id": payment, "org_id": org, "provider": "vietqr",
            "amount": {"amount": "5", "currency": "VND"}, "source_module": "orders",
            "source_id": "o1", "reference": "r"});
        assert_eq!(value(&created(None)), base);
        let mut with_null = base.clone();
        with_null["provider_ref"] = Value::Null;
        assert_eq!(value(&created(Some(None))), with_null);
        let mut with_ref = base.clone();
        with_ref["provider_ref"] = json!("ref");
        assert_eq!(value(&created(Some(Some("ref".to_owned())))), with_ref);

        let succeeded = PaymentSucceeded {
            payment_id: payment,
            org_id: org,
            provider: "vietqr".to_owned(),
            provider_ref: None,
            amount: vnd(5),
            source_module: "orders".to_owned(),
            source_id: None,
            reference: "r".to_owned(),
        };
        assert_eq!(
            value(&succeeded),
            json!({"payment_id": payment, "org_id": org, "provider": "vietqr", "provider_ref": null,
                   "amount": {"amount": "5", "currency": "VND"}, "source_module": "orders",
                   "source_id": null, "reference": "r"})
        );
        let failed = PaymentFailed {
            payment_id: payment,
            org_id: org,
            provider: "vietqr".to_owned(),
            provider_ref: Some("x".to_owned()),
            amount: vnd(5),
            source_module: "orders".to_owned(),
            source_id: None,
            reference: "r".to_owned(),
            reason: "expired".to_owned(),
        };
        assert_eq!(
            value(&failed),
            json!({"payment_id": payment, "org_id": org, "provider": "vietqr", "provider_ref": "x",
                   "amount": {"amount": "5", "currency": "VND"}, "source_module": "orders",
                   "source_id": null, "reference": "r", "reason": "expired"})
        );
        let refunded = PaymentRefunded {
            payment_id: payment,
            org_id: org,
            refund_id: refund,
            amount: vnd(2),
            source_module: "orders".to_owned(),
            source_id: None,
        };
        assert_eq!(
            value(&refunded),
            json!({"payment_id": payment, "org_id": org, "refund_id": refund,
                   "amount": {"amount": "2", "currency": "VND"}, "source_module": "orders",
                   "source_id": null})
        );
    }

    /// Sai lệch, chi trả, tiền giữ: đúng JSON cũ; `resolved_by` vắng / `null` / có giá trị.
    #[test]
    fn sai_lech_chi_tra_giu_nguyen_json() {
        let (id, org, payee, person) =
            (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let opened = ExceptionOpened {
            exception_id: id,
            kind: "unmatched".to_owned(),
            subject: "s".to_owned(),
        };
        assert_eq!(
            value(&opened),
            json!({"exception_id": id, "kind": "unmatched", "subject": "s"})
        );
        let resolved = |resolved_by| ExceptionResolved {
            exception_id: id,
            kind: "unmatched".to_owned(),
            subject: "s".to_owned(),
            resolution: "refunded".to_owned(),
            resolved_by,
        };
        let base = json!({"exception_id": id, "kind": "unmatched", "subject": "s", "resolution": "refunded"});
        assert_eq!(value(&resolved(None)), base);
        let mut with_null = base.clone();
        with_null["resolved_by"] = Value::Null;
        assert_eq!(value(&resolved(Some(None))), with_null);
        let mut with_person = base.clone();
        with_person["resolved_by"] = json!(person);
        assert_eq!(value(&resolved(Some(Some(person)))), with_person);

        let sent = PayoutSent {
            payout_id: id,
            org_id: org,
            payee_org_id: payee,
            amount: vnd(9),
            provider: "p".to_owned(),
        };
        let sent_json = json!({"payout_id": id, "org_id": org, "payee_org_id": payee,
            "amount": {"amount": "9", "currency": "VND"}, "provider": "p"});
        assert_eq!(value(&sent), sent_json);
        let failed = PayoutFailed {
            payout_id: id,
            org_id: org,
            payee_org_id: payee,
            amount: vnd(9),
            provider: "p".to_owned(),
            reason: "no".to_owned(),
        };
        let mut failed_json = sent_json;
        failed_json["reason"] = json!("no");
        assert_eq!(value(&failed), failed_json);
        let released = HoldReleased {
            hold_id: id,
            org_id: org,
            seller_org_id: payee,
            amount: vnd(3),
            source_module: "orders".to_owned(),
            source_id: "o".to_owned(),
        };
        assert_eq!(
            value(&released),
            json!({"hold_id": id, "org_id": org, "seller_org_id": payee,
                   "amount": {"amount": "3", "currency": "VND"}, "source_module": "orders",
                   "source_id": "o"})
        );
    }
}
