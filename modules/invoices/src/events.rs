//! Event module `invoices` phát. Payload chỉ ID, số, số tiền, trạng thái — không tên, email, mã số
//! thuế của người mua.

use autoxide_kernel::event::{Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::money::Money;
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

pub(crate) const DOCUMENT_ISSUED: EventInfo =
    EventInfo::of::<DocumentIssued>("A document was issued.").about_unit();

pub(crate) const DOCUMENT_ACCEPTED: EventInfo =
    EventInfo::of::<DocumentAccepted>("The tax authority accepted an e-invoice.").about_unit();

pub(crate) const DOCUMENT_REJECTED: EventInfo =
    EventInfo::of::<DocumentRejected>("An e-invoice was refused; fix it and issue it again.")
        .about_unit();

pub(crate) const DOCUMENT_CANCELLED: EventInfo =
    EventInfo::of::<DocumentCancelled>("An issued document was cancelled.").about_unit();

pub(crate) const DOCUMENT_CORRECTED: EventInfo =
    EventInfo::of::<DocumentCorrected>("An issued document was adjusted or replaced.").about_unit();

pub(crate) const EXPORT_READY: EventInfo =
    EventInfo::of::<ExportReady>("An accounting export file is ready to download.").about_unit();

/// Implements `Event` for a payload type.
macro_rules! event {
    ($kind:ident, $name:literal) => {
        impl Event for $kind {
            const NAME: &'static str = $name;
        }
    };
}

/// Payload of `invoices.document_issued`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DocumentIssued {
    /// The issued document.
    pub document_id: Uuid,
    /// The organization unit that issued it.
    pub org_id: Uuid,
    /// The kind of document (e.g. `vat_invoice`).
    pub kind: String,
    /// The number series symbol; `null` when the document has none.
    pub symbol: Option<String>,
    /// The document number; `null` when it has none yet.
    pub number: Option<i64>,
    /// The document total.
    pub total: Money,
    /// The module that asked for the document.
    pub source_module: String,
    /// The record in that module; `null` when there is none.
    pub source_id: Option<String>,
}

/// Payload of `invoices.document_accepted`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DocumentAccepted {
    /// The accepted document.
    pub document_id: Uuid,
    /// The organization unit that owns it.
    pub org_id: Uuid,
    /// The code the tax authority gave; `null` when it gave none.
    pub authority_code: Option<String>,
}

/// Payload of `invoices.document_rejected`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DocumentRejected {
    /// The refused document.
    pub document_id: Uuid,
    /// The organization unit that owns it.
    pub org_id: Uuid,
    /// Why it was refused.
    pub reason: Option<String>,
}

/// Payload of `invoices.document_cancelled`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DocumentCancelled {
    /// The cancelled document.
    pub document_id: Uuid,
    /// The organization unit that owns it.
    pub org_id: Uuid,
    /// The module that asked for the document.
    pub source_module: String,
    /// The record in that module; `null` when there is none.
    pub source_id: Option<String>,
}

/// Payload of `invoices.document_corrected`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DocumentCorrected {
    /// The original document that was adjusted or replaced.
    pub document_id: Uuid,
    /// The organization unit that owns it.
    pub org_id: Uuid,
    /// `adjustment` or `replacement`.
    pub relation: String,
    /// The document that adjusts or replaces the original.
    pub by_document_id: Uuid,
}

/// Payload of `invoices.export_ready`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ExportReady {
    /// The export.
    pub export_id: Uuid,
    /// The organization unit that asked for it.
    pub org_id: Uuid,
    /// The accounting profile of the file.
    pub profile: String,
    /// The file format.
    pub format: String,
    /// How many rows the file holds.
    pub rows: usize,
}

event!(DocumentIssued, "invoices.document_issued");
event!(DocumentAccepted, "invoices.document_accepted");
event!(DocumentRejected, "invoices.document_rejected");
event!(DocumentCancelled, "invoices.document_cancelled");
event!(DocumentCorrected, "invoices.document_corrected");
event!(ExportReady, "invoices.export_ready");

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        DOCUMENT_ISSUED,
        DOCUMENT_ACCEPTED,
        DOCUMENT_REJECTED,
        DOCUMENT_CANCELLED,
        DOCUMENT_CORRECTED,
        EXPORT_READY,
    ]
}

/// Số liệu cho báo cáo gộp (bước 38): tổng tiền và số chứng từ đã lập, theo loại chứng từ.
pub(crate) const ISSUED_TOTAL: autoxide_kernel::unstable::report::FactKind =
    autoxide_kernel::unstable::report::FactKind::new(
        "invoices.issued_total",
        "Total of the documents issued, in the currency of each document; dimension `kind` is \
         the kind of document (e.g. `vat_invoice`).",
        autoxide_kernel::unstable::report::Measure::Amount,
        &["kind"],
    );

pub(crate) const ISSUED_COUNT: autoxide_kernel::unstable::report::FactKind =
    autoxide_kernel::unstable::report::FactKind::new(
        "invoices.issued_count",
        "Number of documents issued; dimension `kind` is the kind of document.",
        autoxide_kernel::unstable::report::Measure::Quantity,
        &["kind"],
    );

pub(crate) fn facts() -> Vec<autoxide_kernel::unstable::report::FactSource> {
    vec![autoxide_kernel::unstable::report::FactSource::new(
        DOCUMENT_ISSUED.name(),
        vec![ISSUED_TOTAL, ISSUED_COUNT],
        issued_facts,
    )]
}

/// `invoices.document_issued` → tổng tiền và một chứng từ, theo loại.
fn issued_facts(
    event: &autoxide_kernel::event::Delivered,
) -> Result<Vec<autoxide_kernel::unstable::report::Fact>, autoxide_kernel::error::Error> {
    use autoxide_kernel::unstable::report::{Fact, money_field, org_field};
    let org = org_field(&event.payload);
    let kind = event.payload.get("kind").and_then(Value::as_str).unwrap_or("unknown").to_owned();
    let mut facts = Vec::new();
    if let Some(total) = money_field(&event.payload, "total")? {
        facts.push(
            Fact::new(ISSUED_TOTAL.kind, event.occurred_at)
                .org(org)
                .amount(total)
                .dimension("kind", kind.clone()),
        );
    }
    facts.push(
        Fact::new(ISSUED_COUNT.kind, event.occurred_at)
            .org(org)
            .quantity(1)
            .dimension("kind", kind),
    );
    Ok(facts)
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::money::Currency;
    use serde_json::json;

    use super::*;

    fn value<T: Serialize>(payload: &T) -> Value {
        serde_json::to_value(payload).unwrap()
    }

    #[test]
    fn moi_event_co_schema_payload() {
        for event in all() {
            assert!(event.payload_schema().is_some(), "{} has no payload schema", event.name());
        }
    }

    /// Payload có kiểu phải cho ra đúng JSON như khi còn dựng bằng `json!` (hợp đồng với module khác).
    #[test]
    fn payload_giu_nguyen_json() {
        let (document, org, other) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let issued = DocumentIssued {
            document_id: document,
            org_id: org,
            kind: "vat_invoice".to_owned(),
            symbol: Some("C26TAA".to_owned()),
            number: None,
            total: Money::new(1999, Currency::VND),
            source_module: "orders".to_owned(),
            source_id: None,
        };
        assert_eq!(
            value(&issued),
            json!({"document_id": document, "org_id": org, "kind": "vat_invoice", "symbol": "C26TAA",
                   "number": null, "total": {"amount": "1999", "currency": "VND"},
                   "source_module": "orders", "source_id": null})
        );
        assert_eq!(
            value(&DocumentAccepted { document_id: document, org_id: org, authority_code: None }),
            json!({"document_id": document, "org_id": org, "authority_code": null})
        );
        assert_eq!(
            value(&DocumentRejected {
                document_id: document,
                org_id: org,
                reason: Some("bad".to_owned())
            }),
            json!({"document_id": document, "org_id": org, "reason": "bad"})
        );
        let cancelled = DocumentCancelled {
            document_id: document,
            org_id: org,
            source_module: "orders".to_owned(),
            source_id: Some("42".to_owned()),
        };
        assert_eq!(
            value(&cancelled),
            json!({"document_id": document, "org_id": org, "source_module": "orders", "source_id": "42"})
        );
        let corrected = DocumentCorrected {
            document_id: document,
            org_id: org,
            relation: "replacement".to_owned(),
            by_document_id: other,
        };
        assert_eq!(
            value(&corrected),
            json!({"document_id": document, "org_id": org, "relation": "replacement", "by_document_id": other})
        );
        let ready = ExportReady {
            export_id: document,
            org_id: org,
            profile: "misa".to_owned(),
            format: "csv".to_owned(),
            rows: 7,
        };
        assert_eq!(
            value(&ready),
            json!({"export_id": document, "org_id": org, "profile": "misa", "format": "csv", "rows": 7})
        );
    }
}
