//! Event module `inventory` phát. Cùng hình dạng `{"before": …, "after": …}` với mọi module; ghi
//! CÙNG transaction với thay đổi (luật kiến trúc 3). Tên event module khác hay nghe là hằng trong
//! `api::events`.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::money::Money;
use autoxide_kernel::time::{Date, Timestamp};
use serde::Serialize;
use uuid::Uuid;

use crate::api::events as names;

/// Cài `Event` cho một kiểu payload: tên + `Change<Snapshot>`.
macro_rules! event {
    ($kind:ident, $change:ty, $name:expr) => {
        /// Payload of this event.
        #[derive(Debug, Serialize, Schema)]
        pub(crate) struct $kind(pub $change);

        impl Event for $kind {
            const NAME: &'static str = $name;
        }
    };
}

/// The stock of a variant in a warehouse before a change.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct LevelBefore {
    /// Units on hand before.
    pub on_hand: i64,
    /// Units available (on hand minus reserved) before.
    pub available: i64,
}

/// The stock of a variant in a warehouse.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct LevelSnapshot {
    /// The stock level.
    pub level_id: Uuid,
    /// The warehouse (organization unit).
    pub org_id: Uuid,
    /// The variant.
    pub variant_id: Uuid,
    /// Units on hand.
    pub on_hand: i64,
    /// Units available (on hand minus reserved).
    pub available: i64,
    /// Units reserved.
    pub reserved: i64,
}

/// `inventory.level_changed`: stock before and after.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct LevelChange {
    /// The stock before the change.
    pub before: LevelBefore,
    /// The stock after the change.
    pub after: LevelSnapshot,
}

/// The stock that reached its reorder point.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct LowStockSnapshot {
    /// The stock level.
    pub level_id: Uuid,
    /// The warehouse (organization unit).
    pub org_id: Uuid,
    /// The variant.
    pub variant_id: Uuid,
    /// Units on hand.
    pub on_hand: i64,
    /// Units available (on hand minus reserved).
    pub available: i64,
    /// Units reserved.
    pub reserved: i64,
    /// The reorder point the available stock fell to or below.
    pub reorder_point: i64,
}

/// A line of the stock movement ledger.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct MovementSnapshot {
    /// The ledger line.
    pub id: Uuid,
    /// The stock level it moved.
    pub level_id: Uuid,
    /// The warehouse (organization unit).
    pub org_id: Uuid,
    /// The variant.
    pub variant_id: Uuid,
    /// The kind of movement (receipt, sale, return, adjustment…).
    pub kind: String,
    /// Units moved; negative when stock left.
    pub quantity: i64,
    /// The kind of record that caused the movement.
    pub source_type: String,
    /// The record that caused the movement.
    pub source_id: Uuid,
}

/// The new weighted average cost of a variant in a warehouse.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CostSnapshot {
    /// The warehouse (organization unit).
    pub org_id: Uuid,
    /// The variant.
    pub variant_id: Uuid,
    /// The new weighted average unit cost.
    pub unit_cost: Money,
}

/// A part of an order line held at one warehouse.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ReservedLineSnapshot {
    /// The order line.
    pub line_key: String,
    /// The real variant deducted (the component, when the line is a combo).
    pub variant_id: Uuid,
    /// The combo variant of the order line, when the line is a combo.
    pub bundle_variant_id: Option<Uuid>,
    /// The warehouse (organization unit).
    pub warehouse_org_id: Uuid,
    /// Units held.
    pub quantity: i64,
    /// Units already issued.
    pub fulfilled_quantity: i64,
    /// Units already released.
    pub released_quantity: i64,
    /// Held although sellable stock was not enough.
    pub backordered: bool,
    /// Pre-order line.
    pub preordered: bool,
    /// Pre-order line: units of incoming stock allocated so far.
    pub allocated_quantity: i64,
}

/// A stock hold of an order.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ReservationSnapshot {
    /// The hold.
    pub id: Uuid,
    /// The order.
    pub order_id: Uuid,
    /// The selling organization unit (same as `selling_org_id`).
    pub org_id: Uuid,
    /// The selling organization unit, owner of the order.
    pub selling_org_id: Uuid,
    /// `held`, `confirmed`, `released`, `expired` or `fulfilled`.
    pub status: String,
    /// When the hold expires; `null` once confirmed or finished.
    pub expires_at: Option<Timestamp>,
    /// The parts held.
    pub lines: Vec<ReservedLineSnapshot>,
}

/// A stock hold that ended, with the reason.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ReservationEndedSnapshot {
    /// The hold, as in `inventory.reservation_held`.
    #[serde(flatten)]
    pub reservation: ReservationSnapshot,
    /// Why the hold ended.
    pub reason: String,
}

/// One line of a stock transfer.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TransferLineSnapshot {
    /// The variant.
    pub variant_id: Uuid,
    /// Units to move.
    pub quantity: i64,
    /// Units received so far.
    pub received_quantity: i64,
}

/// A stock transfer between warehouses.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TransferSnapshot {
    /// The transfer.
    pub id: Uuid,
    /// The organization unit the event is about: the source when shipped, the destination when
    /// received.
    pub org_id: Uuid,
    /// The transfer number.
    pub number: String,
    /// The source warehouse.
    pub from_org_id: Uuid,
    /// The destination warehouse.
    pub to_org_id: Uuid,
    /// The status of the transfer.
    pub status: String,
    /// The lines.
    pub lines: Vec<TransferLineSnapshot>,
}

/// A difference found by a stock count.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CountDifference {
    /// The variant.
    pub variant_id: Uuid,
    /// Counted minus expected units.
    pub difference: i64,
}

/// A stock count that was applied.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CountSnapshot {
    /// The count.
    pub id: Uuid,
    /// The count number.
    pub number: String,
    /// The warehouse (organization unit).
    pub org_id: Uuid,
    /// The differences written to the ledger.
    pub differences: Vec<CountDifference>,
}

/// A lot that expired.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct LotSnapshot {
    /// The lot.
    pub lot_id: Uuid,
    /// The lot code.
    pub lot_code: String,
    /// The warehouse (organization unit).
    pub org_id: Uuid,
    /// The variant.
    pub variant_id: Uuid,
    /// The expiry date.
    pub expires_on: Option<Date>,
    /// Units written off.
    pub quantity: i64,
}

/// Incoming stock allocated to a pre-order line.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PreorderSnapshot {
    /// The hold the line belongs to.
    pub reservation_id: Uuid,
    /// The order; `null` when the line is no longer tied to one.
    pub order_id: Option<Uuid>,
    /// The order line.
    pub line_key: String,
    /// The variant.
    pub variant_id: Uuid,
    /// The selling organization unit; `null` when it is unknown.
    pub org_id: Option<Uuid>,
    /// The warehouse the stock arrived at.
    pub warehouse_org_id: Uuid,
    /// Units allocated now.
    pub quantity: i64,
    /// Units allocated so far, including these.
    pub allocated_quantity: i64,
}

/// One line of a goods receipt.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ReceiptLineSnapshot {
    /// The variant.
    pub variant_id: Uuid,
    /// Units received.
    pub quantity: i64,
}

/// A goods receipt.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ReceiptSnapshot {
    /// The receipt.
    pub id: Uuid,
    /// The receipt number.
    pub number: String,
    /// The warehouse (organization unit).
    pub org_id: Uuid,
    /// The supplier.
    pub supplier_id: Option<Uuid>,
    /// The purchase order the goods were ordered with.
    pub purchase_order_id: Option<Uuid>,
    /// The value of the goods.
    pub total: Money,
    /// The lines.
    pub lines: Vec<ReceiptLineSnapshot>,
}

/// Goods returned to a supplier.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SupplierReturnSnapshot {
    /// The return.
    pub id: Uuid,
    /// The return number.
    pub number: String,
    /// The warehouse (organization unit).
    pub org_id: Uuid,
    /// The supplier.
    pub supplier_id: Uuid,
    /// The value of the goods.
    pub total: Money,
}

event!(LevelChanged, LevelChange, names::LEVEL_CHANGED);
event!(LowStock, Change<LowStockSnapshot>, names::LOW_STOCK);
event!(OutOfStock, Change<LevelSnapshot>, names::OUT_OF_STOCK);
event!(MovementRecorded, Change<MovementSnapshot>, names::MOVEMENT_RECORDED);
event!(CostChanged, Change<CostSnapshot>, names::COST_CHANGED);
event!(ReservationHeld, Change<ReservationSnapshot>, names::RESERVATION_HELD);
event!(ReservationConfirmed, Change<ReservationSnapshot>, names::RESERVATION_CONFIRMED);
event!(ReservationReleased, Change<ReservationEndedSnapshot>, names::RESERVATION_RELEASED);
event!(ReservationExpired, Change<ReservationEndedSnapshot>, names::RESERVATION_EXPIRED);
event!(TransferShipped, Change<TransferSnapshot>, "inventory.transfer_shipped");
event!(TransferReceived, Change<TransferSnapshot>, "inventory.transfer_received");
event!(CountApplied, Change<CountSnapshot>, "inventory.count_applied");
event!(LotExpired, Change<LotSnapshot>, "inventory.lot_expired");
event!(PreorderAllocated, Change<PreorderSnapshot>, names::PREORDER_ALLOCATED);
event!(GoodsReceived, Change<ReceiptSnapshot>, "inventory.goods_received");
event!(SupplierReturned, Change<SupplierReturnSnapshot>, "inventory.supplier_returned");

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        EventInfo::of::<LevelChanged>(
            "The stock of a variant in a warehouse changed (on hand, available).",
        )
        .about_unit(),
        EventInfo::of::<LowStock>(
            "The available stock of a variant in a warehouse fell to its reorder point or below.",
        )
        .about_unit(),
        EventInfo::of::<OutOfStock>(
            "The available stock of a variant in a warehouse fell to zero or below.",
        )
        .about_unit(),
        EventInfo::of::<MovementRecorded>(
            "A line was added to the stock movement ledger (receipt, sale, return, adjustment…).",
        )
        .about_unit(),
        EventInfo::of::<CostChanged>(
            "The weighted average unit cost of a variant in a warehouse changed.",
        )
        .about_unit(),
        EventInfo::of::<ReservationHeld>("Stock was reserved for an order.").about_unit(),
        EventInfo::of::<ReservationConfirmed>(
            "A stock reservation was confirmed: the order was placed.",
        )
        .about_unit(),
        EventInfo::of::<ReservationReleased>(
            "A stock reservation was released (order cancelled, payment failed, released by hand).",
        )
        .about_unit(),
        EventInfo::of::<ReservationExpired>(
            "A stock reservation expired before the order was confirmed.",
        )
        .about_unit(),
        EventInfo::of::<TransferShipped>(
            "A stock transfer left its source warehouse and is in transit.",
        )
        .about_unit(),
        EventInfo::of::<TransferReceived>(
            "Goods of a stock transfer arrived at the destination (all or part).",
        )
        .about_unit(),
        EventInfo::of::<CountApplied>(
            "A stock count was applied: its differences were written to the ledger.",
        )
        .about_unit(),
        EventInfo::of::<LotExpired>(
            "A lot passed its expiry date and its units were written off the stock.",
        )
        .about_unit(),
        EventInfo::of::<PreorderAllocated>(
            "Arrived stock was allocated to a pre-order line, in the order pre-orders were placed.",
        )
        .about_unit(),
        EventInfo::of::<GoodsReceived>(
            "Goods were received into a warehouse with a goods receipt.",
        )
        .about_unit(),
        EventInfo::of::<SupplierReturned>("Goods were returned to a supplier.").about_unit(),
    ]
}

/// Chủ thể (subject) của event về dòng tồn `id`.
pub(crate) fn level_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("inventory.level:{id}"))
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::money::Currency;
    use serde_json::{Value, json};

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
        let (level, org, variant, other) =
            (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let snapshot = LevelSnapshot {
            level_id: level,
            org_id: org,
            variant_id: variant,
            on_hand: 10,
            available: 7,
            reserved: 3,
        };
        let snapshot_json = json!({"level_id": level, "org_id": org, "variant_id": variant,
            "on_hand": 10, "available": 7, "reserved": 3});
        // Đổi tồn: `before` chỉ có hai số, `after` đủ.
        let changed = LevelChanged(LevelChange {
            before: LevelBefore { on_hand: 8, available: 5 },
            after: snapshot.clone(),
        });
        assert_eq!(
            value(&changed),
            json!({"before": {"on_hand": 8, "available": 5}, "after": snapshot_json})
        );
        assert_eq!(value(&OutOfStock(Change::created(snapshot))), json!({"after": snapshot_json}));
        let low = LowStockSnapshot {
            level_id: level,
            org_id: org,
            variant_id: variant,
            on_hand: 10,
            available: 7,
            reserved: 3,
            reorder_point: 7,
        };
        let mut low_json = snapshot_json;
        low_json["reorder_point"] = json!(7);
        assert_eq!(value(&LowStock(Change::created(low))), json!({"after": low_json}));
        let cost = CostSnapshot {
            org_id: org,
            variant_id: variant,
            unit_cost: Money::new(1200, Currency::VND),
        };
        assert_eq!(
            value(&CostChanged(Change::created(cost))),
            json!({"after": {"org_id": org, "variant_id": variant,
                "unit_cost": {"amount": "1200", "currency": "VND"}}})
        );
        // Giữ hàng: `org_id` = `selling_org_id`; kết thúc kèm `reason`, phẳng trong `after`.
        let reservation = || ReservationSnapshot {
            id: level,
            order_id: other,
            org_id: org,
            selling_org_id: org,
            status: "released".to_owned(),
            expires_at: None,
            lines: vec![ReservedLineSnapshot {
                line_key: "l1".to_owned(),
                variant_id: variant,
                bundle_variant_id: None,
                warehouse_org_id: org,
                quantity: 2,
                fulfilled_quantity: 0,
                released_quantity: 2,
                backordered: false,
                preordered: false,
                allocated_quantity: 0,
            }],
        };
        let held = value(&reservation());
        assert_eq!(
            held,
            json!({"id": level, "order_id": other, "org_id": org, "selling_org_id": org,
                "status": "released", "expires_at": null,
                "lines": [{"line_key": "l1", "variant_id": variant, "bundle_variant_id": null,
                    "warehouse_org_id": org, "quantity": 2, "fulfilled_quantity": 0,
                    "released_quantity": 2, "backordered": false, "preordered": false,
                    "allocated_quantity": 0}]})
        );
        let ended = ReservationReleased(Change::created(ReservationEndedSnapshot {
            reservation: reservation(),
            reason: "cancelled".to_owned(),
        }));
        let mut ended_json = held;
        ended_json["reason"] = json!("cancelled");
        assert_eq!(value(&ended), json!({"after": ended_json}));
        // Đơn đặt trước không còn gắn đơn: `order_id` là `null`.
        let preorder = PreorderSnapshot {
            reservation_id: level,
            order_id: None,
            line_key: "l1".to_owned(),
            variant_id: variant,
            org_id: None,
            warehouse_org_id: org,
            quantity: 1,
            allocated_quantity: 3,
        };
        assert_eq!(
            value(&preorder),
            json!({"reservation_id": level, "order_id": null, "line_key": "l1",
                "variant_id": variant, "org_id": null, "warehouse_org_id": org,
                "quantity": 1, "allocated_quantity": 3})
        );
        // Lô không hạn dùng: `expires_on` là `null`.
        let lot = LotSnapshot {
            lot_id: level,
            lot_code: "L1".to_owned(),
            org_id: org,
            variant_id: variant,
            expires_on: None,
            quantity: 4,
        };
        assert_eq!(
            value(&lot),
            json!({"lot_id": level, "lot_code": "L1", "org_id": org, "variant_id": variant,
                "expires_on": null, "quantity": 4})
        );
        let receipt = ReceiptSnapshot {
            id: level,
            number: "R-1".to_owned(),
            org_id: org,
            supplier_id: None,
            purchase_order_id: None,
            total: Money::new(500, Currency::VND),
            lines: vec![ReceiptLineSnapshot { variant_id: variant, quantity: 5 }],
        };
        assert_eq!(
            value(&receipt),
            json!({"id": level, "number": "R-1", "org_id": org, "supplier_id": null,
                "purchase_order_id": null, "total": {"amount": "500", "currency": "VND"},
                "lines": [{"variant_id": variant, "quantity": 5}]})
        );
        let returned = SupplierReturnSnapshot {
            id: level,
            number: "S-1".to_owned(),
            org_id: org,
            supplier_id: other,
            total: Money::new(500, Currency::VND),
        };
        assert_eq!(
            value(&returned),
            json!({"id": level, "number": "S-1", "org_id": org, "supplier_id": other,
                "total": {"amount": "500", "currency": "VND"}})
        );
        let count = CountSnapshot {
            id: level,
            number: "C-1".to_owned(),
            org_id: org,
            differences: vec![CountDifference { variant_id: variant, difference: -2 }],
        };
        assert_eq!(
            value(&count),
            json!({"id": level, "number": "C-1", "org_id": org,
                "differences": [{"variant_id": variant, "difference": -2}]})
        );
    }
}
