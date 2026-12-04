//! Event module `shipping` phát. Cùng hình dạng `{"before": …, "after": …}` với mọi module; ghi
//! CÙNG transaction với thay đổi (luật kiến trúc 3). Tên event là hằng trong `api::events` để
//! module khác (`orders`) nghe đúng tên. Payload của event vận đơn là `ShipmentEvent`: chỉ ID và
//! trạng thái, không mang tên, số điện thoại hay địa chỉ người nhận.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::money::Money;
use serde::Serialize;
use uuid::Uuid;

use crate::api::ShipmentEvent;
use crate::api::events as names;

/// Một loại event vận đơn: tên + `Change<ShipmentEvent>`.
macro_rules! shipment_event {
    ($kind:ident, $name:expr) => {
        /// Payload of a shipment event: the shipment before and after the change.
        #[derive(Debug, Serialize, Schema)]
        pub(crate) struct $kind(pub Change<ShipmentEvent>);

        impl Event for $kind {
            const NAME: &'static str = $name;
        }
    };
}

shipment_event!(ShipmentCreated, names::SHIPMENT_CREATED);
shipment_event!(ShipmentBooked, names::SHIPMENT_BOOKED);
shipment_event!(ShipmentStatusChanged, names::SHIPMENT_STATUS_CHANGED);
shipment_event!(ShipmentDelivered, names::SHIPMENT_DELIVERED);
shipment_event!(ShipmentDeliveryFailed, names::SHIPMENT_DELIVERY_FAILED);
shipment_event!(ShipmentReturned, names::SHIPMENT_RETURNED);
shipment_event!(ShipmentCancelled, names::SHIPMENT_CANCELLED);
shipment_event!(BookingFailed, names::BOOKING_FAILED);
shipment_event!(CodCollected, names::COD_COLLECTED);

/// A carrier account, as events tell it. Never carries its credentials.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CarrierAccountSnapshot {
    /// The carrier account.
    pub id: Uuid,
    /// The organization unit that owns the account.
    pub org_id: Uuid,
    /// The carrier's code.
    pub carrier_code: String,
    /// The name of the account.
    pub name: String,
    /// `production` or `sandbox`.
    pub environment: String,
    /// Whether the account is in use.
    pub active: bool,
    /// The result of the last credentials check.
    pub check_status: String,
}

/// Where the money of a settled COD was paid.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CodPaidTo {
    /// Always `carrier_account_payee`: the carrier account's payee.
    pub kind: String,
    /// The carrier account of the shipment.
    pub carrier_account_id: Option<Uuid>,
}

/// The shipment of a `shipping.cod_settled` event, plus who gets the money.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CodSettledSnapshot {
    /// The shipment, as in every shipment event.
    #[serde(flatten)]
    pub shipment: ShipmentEvent,
    /// The seller the cash on delivery belongs to.
    pub seller_org_id: Uuid,
    /// Where the money was paid.
    pub paid_to: CodPaidTo,
    /// The carrier statement line that settled it.
    pub statement_line_id: Uuid,
}

/// A cash-on-delivery discrepancy that was opened.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CodMismatchSnapshot {
    /// The discrepancy.
    pub discrepancy_id: Uuid,
    /// The kind of discrepancy.
    pub kind: String,
    /// The shipment it is about; `null` when the statement matches no shipment.
    pub shipment_id: Option<Uuid>,
    /// The organization unit of the shipment; `null` when there is no shipment (the whole tenant).
    pub org_id: Option<Uuid>,
    /// The order of the shipment; `null` when there is no shipment.
    pub order_id: Option<Uuid>,
    /// The COD amount the shipment expects; `null` when it cannot be stated.
    pub expected: Option<Money>,
    /// The COD amount the carrier reported; `null` when it cannot be stated.
    pub reported: Option<Money>,
}

/// A cash-on-delivery discrepancy that was resolved.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CodResolvedSnapshot {
    /// The discrepancy.
    pub discrepancy_id: Uuid,
    /// The organization unit of the shipment; `null` when there is no shipment.
    pub org_id: Option<Uuid>,
    /// The reason code of the resolution.
    pub resolution_code: String,
    /// The shipment it was about; `null` when there was none.
    pub shipment_id: Option<Uuid>,
}

/// Payload of `shipping.carrier_account_changed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CarrierAccountChanged(pub Change<CarrierAccountSnapshot>);

impl Event for CarrierAccountChanged {
    const NAME: &'static str = names::CARRIER_ACCOUNT_CHANGED;
}

/// Payload of `shipping.cod_settled`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CodSettled(pub Change<CodSettledSnapshot>);

impl Event for CodSettled {
    const NAME: &'static str = names::COD_SETTLED;
}

/// Payload of `shipping.cod_mismatch`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CodMismatch(pub Change<CodMismatchSnapshot>);

impl Event for CodMismatch {
    const NAME: &'static str = names::COD_MISMATCH;
}

/// Payload of `shipping.cod_discrepancy_resolved`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CodDiscrepancyResolved(pub Change<CodResolvedSnapshot>);

impl Event for CodDiscrepancyResolved {
    const NAME: &'static str = names::COD_DISCREPANCY_RESOLVED;
}

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        EventInfo::of::<ShipmentCreated>("A shipment was created (pending), from an order or by staff.")
            .about_unit(),
        EventInfo::of::<ShipmentBooked>(
            "A shipment was booked with its carrier and has a tracking number.",
        )
        .about_unit(),
        EventInfo::of::<ShipmentStatusChanged>("The status of a shipment changed (any change).")
            .about_unit(),
        EventInfo::of::<ShipmentDelivered>("A shipment was delivered to the buyer.").about_unit(),
        EventInfo::of::<ShipmentDeliveryFailed>("A delivery attempt failed.").about_unit(),
        EventInfo::of::<ShipmentReturned>("A shipment came back to the shop.").about_unit(),
        EventInfo::of::<ShipmentCancelled>("A shipment was cancelled before pickup.").about_unit(),
        EventInfo::of::<BookingFailed>(
            "The carrier refused a booking; the shipment is pending again.",
        )
        .about_unit(),
        EventInfo::of::<CodCollected>("The carrier collected the cash on delivery of a shipment.")
            .about_unit(),
        EventInfo::of::<CodSettled>(
            "A carrier statement settled the cash on delivery of a shipment; carries `seller_org_id` and \
             where the money was paid.",
        )
        .about_unit(),
        EventInfo::of::<CodMismatch>(
            "A carrier statement does not match a shipment, or a delivered shipment is missing from \
             statements for too long.",
        )
        .about_unit(),
        EventInfo::of::<CodDiscrepancyResolved>(
            "A cash-on-delivery discrepancy was resolved with a reason code.",
        )
        .about_unit(),
        EventInfo::of::<CarrierAccountChanged>(
            "A carrier account was connected or changed (never with its credentials).",
        )
        .about_unit(),
    ]
}

/// Ghi event vận đơn theo tên (tên thuộc `api::events`), cho chỗ chọn tên lúc chạy.
pub(crate) async fn record_shipment<C: autoxide_kernel::db::Executor>(
    outbox: &autoxide_kernel::event::Outbox,
    connection: &C,
    tenant: &autoxide_kernel::tenancy::TenantContext,
    actor: autoxide_kernel::event::Actor,
    name: &'static str,
    subject: Option<String>,
    change: &Change<ShipmentEvent>,
) -> Result<(), autoxide_kernel::error::Error> {
    let change = change.clone();
    macro_rules! go {
        ($kind:ident) => {
            outbox.record(connection, tenant, actor, subject, &$kind(change)).await
        };
    }
    match name {
        names::SHIPMENT_CREATED => go!(ShipmentCreated),
        names::SHIPMENT_BOOKED => go!(ShipmentBooked),
        names::SHIPMENT_STATUS_CHANGED => go!(ShipmentStatusChanged),
        names::SHIPMENT_DELIVERED => go!(ShipmentDelivered),
        names::SHIPMENT_DELIVERY_FAILED => go!(ShipmentDeliveryFailed),
        names::SHIPMENT_RETURNED => go!(ShipmentReturned),
        names::SHIPMENT_CANCELLED => go!(ShipmentCancelled),
        names::BOOKING_FAILED => go!(BookingFailed),
        names::COD_COLLECTED => go!(CodCollected),
        other => Err(autoxide_kernel::error::Error::internal(format!(
            "event `{other}` is not a shipment event of `shipping`"
        ))),
    }
}

/// Chủ thể của event về vận đơn `id`.
pub(crate) fn shipment_subject(id: Uuid) -> Option<String> {
    Some(format!("shipping.shipment:{id}"))
}

/// Chủ thể của event về tài khoản hãng `id`.
pub(crate) fn account_subject(id: Uuid) -> Option<String> {
    Some(format!("shipping.carrier_account:{id}"))
}

/// Chủ thể của event về chênh lệch COD `id`.
pub(crate) fn discrepancy_subject(id: Uuid) -> Option<String> {
    Some(format!("shipping.cod_discrepancy:{id}"))
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::money::Currency;
    use autoxide_kernel::tenancy::OrgId;
    use autoxide_kernel::time::Timestamp;
    use serde_json::{Value, json};

    use super::*;
    use crate::api::{Direction, ShipmentStatus};

    fn value<T: Serialize>(payload: &T) -> Value {
        serde_json::to_value(payload).unwrap()
    }

    fn shipment(org: Uuid) -> ShipmentEvent {
        ShipmentEvent {
            shipment_id: Uuid::now_v7(),
            order_id: Uuid::now_v7(),
            request_key: "k".to_owned(),
            direction: Direction::Outbound,
            org_id: OrgId::from_uuid(org),
            status: ShipmentStatus::Pending,
            tracking_number: None,
            carrier_code: None,
            cod_amount: Some(Money::new(5, Currency::VND)),
            at: Timestamp::now(),
        }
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
        let org = Uuid::now_v7();
        let after = shipment(org);
        let plain = value(&after);
        // `before` vắng khi tạo, có khi cập nhật.
        assert_eq!(
            value(&ShipmentCreated(Change::created(after.clone()))),
            json!({"after": plain})
        );
        assert_eq!(
            value(&ShipmentBooked(Change::updated(after.clone(), after.clone()))),
            json!({"before": plain, "after": plain})
        );
        // COD đã đối soát: các trường của vận đơn cộng ba trường riêng, phẳng trong `after`.
        let (line, account) = (Uuid::now_v7(), Uuid::now_v7());
        let settled = CodSettled(Change::created(CodSettledSnapshot {
            shipment: after.clone(),
            seller_org_id: org,
            paid_to: CodPaidTo {
                kind: "carrier_account_payee".to_owned(),
                carrier_account_id: Some(account),
            },
            statement_line_id: line,
        }));
        let mut expected = plain.clone();
        expected["seller_org_id"] = json!(org);
        expected["paid_to"] =
            json!({"kind": "carrier_account_payee", "carrier_account_id": account});
        expected["statement_line_id"] = json!(line);
        assert_eq!(value(&settled), json!({"after": expected}));
        // Chênh lệch COD không khớp vận đơn nào: các trường vận đơn là `null`.
        let id = Uuid::now_v7();
        let mismatch = CodMismatch(Change::created(CodMismatchSnapshot {
            discrepancy_id: id,
            kind: "unknown_shipment".to_owned(),
            shipment_id: None,
            org_id: None,
            order_id: None,
            expected: None,
            reported: Some(Money::new(7, Currency::VND)),
        }));
        assert_eq!(
            value(&mismatch),
            json!({"after": {"discrepancy_id": id, "kind": "unknown_shipment", "shipment_id": null,
                "org_id": null, "order_id": null, "expected": null,
                "reported": {"amount": "7", "currency": "VND"}}})
        );
        let resolved = CodDiscrepancyResolved(Change::created(CodResolvedSnapshot {
            discrepancy_id: id,
            org_id: Some(org),
            resolution_code: "written_off".to_owned(),
            shipment_id: None,
        }));
        assert_eq!(
            value(&resolved),
            json!({"after": {"discrepancy_id": id, "org_id": org,
                "resolution_code": "written_off", "shipment_id": null}})
        );
        let snapshot = CarrierAccountSnapshot {
            id,
            org_id: org,
            carrier_code: "ghn".to_owned(),
            name: "Main".to_owned(),
            environment: "sandbox".to_owned(),
            active: true,
            check_status: "ok".to_owned(),
        };
        assert_eq!(
            value(&CarrierAccountChanged(Change::created(snapshot))),
            json!({"after": {"id": id, "org_id": org, "carrier_code": "ghn", "name": "Main",
                "environment": "sandbox", "active": true, "check_status": "ok"}})
        );
    }
}
