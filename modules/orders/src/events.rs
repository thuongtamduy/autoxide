//! Event module `orders` phát. Phần lớn có hình dạng `{"before": …, "after": …}` như mọi module; ghi CÙNG
//! transaction với thay đổi (luật kiến trúc 3). Tên event là hằng trong `api::events` để module khác
//! nghe đúng tên. Mỗi event có kiểu payload `Serialize + Schema` — schema đi vào `docs/events.json`.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::money::Money;
use autoxide_kernel::time::{Date, Timestamp};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use crate::api::events as names;

/// Cài `Event` cho một kiểu payload: tên + dữ liệu.
macro_rules! event {
    ($kind:ident, $payload:ty, $name:expr) => {
        /// Payload of this event.
        #[derive(Debug, Clone, Serialize, Schema)]
        pub(crate) struct $kind(pub $payload);

        impl Event for $kind {
            const NAME: &'static str = $name;
        }
    };
}

// ── Đơn ─────────────────────────────────────────────────────────────────────────────────────────

/// One line of an order in an event.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct OrderLineSnapshot {
    /// The order line.
    pub line_id: Uuid,
    /// The key of the line within the order.
    pub line_key: String,
    /// The variant bought.
    pub variant_id: Uuid,
    /// The product of the variant.
    pub product_id: Uuid,
    /// The organization unit that sells the line.
    pub seller_org_id: Uuid,
    /// Units bought.
    pub quantity: i64,
    /// The warehouse that holds the stock; `null` when none is chosen.
    pub warehouse_org_id: Option<Uuid>,
    /// The line total after discounts, tax excluded or included as the line was priced.
    pub net: Money,
    /// The tax of the line.
    pub tax: Money,
}

/// A line of an order with the units that no shipment carried, and every unit now with the buyer.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct DeliveredLine {
    /// The key of the order line.
    pub line_key: String,
    /// The variant.
    pub variant_id: Uuid,
    /// The units this event is about: units no shipment carried (`orders.order_delivered`), or units the
    /// shipment carried (`orders.fulfillment_delivered`).
    pub quantity: i64,
    /// Every unit of the line that has reached the buyer.
    pub delivered_quantity: i64,
    /// The serial numbers recorded for the line.
    pub serials: Vec<String>,
}

/// An order in an event: identity, status, money and lines.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct OrderSnapshot {
    /// The order.
    pub order_id: Uuid,
    /// The tenant.
    pub tenant_id: Uuid,
    /// The organization unit that owns the order.
    pub org_id: Uuid,
    /// `web`, `pos` or a channel code.
    pub channel: String,
    /// The order number.
    pub number: String,
    /// The status of the order.
    pub status: String,
    /// The payment status of the order.
    pub payment_status: String,
    /// How the buyer pays.
    pub payment_method: String,
    /// Who collects the money.
    pub funds_flow: String,
    /// The buyer's account; `null` for a guest.
    pub buyer_user_id: Option<Uuid>,
    /// A per-tenant HMAC contact key of the buyer's phone number (not the number); `null` when none.
    pub buyer_key: Option<String>,
    /// When the order was placed.
    pub placed_at: Timestamp,
    /// The reference stock and promotion holds carry.
    pub hold_reference: String,
    /// The order total.
    pub total: Money,
    /// The amount paid so far.
    pub paid: Money,
    /// What the buyer paid for goods: after discounts, tax included, shipping fee excluded, and not what was
    /// paid by points or gift card.
    pub goods_paid: Money,
    /// The lines.
    pub lines: Vec<OrderLineSnapshot>,
    /// What caused the change of status (the reason when one was given); absent on an order created
    /// already confirmed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
    /// Only on `orders.order_delivered`: every line with units left after cancellations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivered_lines: Option<Vec<DeliveredLine>>,
}

/// The status of an order before a change.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct OrderBefore {
    /// The order.
    pub order_id: Uuid,
    /// The status before.
    pub status: String,
}

/// An order before and after a change of status. `before` is absent when the order was created.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct OrderChange {
    /// The status before the change.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<OrderBefore>,
    /// The order after the change.
    pub after: OrderSnapshot,
}

/// A payment of an order.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct PaymentSnapshot {
    /// The order.
    pub order_id: Uuid,
    /// The organization unit that owns the order.
    pub org_id: Uuid,
    /// The payment.
    pub payment_id: Uuid,
    /// The amount.
    pub amount: Money,
    /// The payment arrived after the order was cancelled, and is refunded.
    pub late: bool,
    /// Present (`true`) only when the payment is an attempt replaced by a newer one: it does not count towards
    /// the order and is refunded through the payment partner.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub superseded: bool,
}

/// A refund of an order.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct RefundSnapshot {
    /// The order.
    pub order_id: Uuid,
    /// The tenant.
    pub tenant_id: Uuid,
    /// The organization unit that owns the order.
    pub org_id: Uuid,
    /// The channel of the order.
    pub channel: String,
    /// The refund.
    pub refund_id: Uuid,
    /// The return it belongs to; `null` for a refund of a cancellation.
    pub return_id: Option<Uuid>,
    /// The payment refunded.
    pub payment_id: Uuid,
    /// The amount paid back.
    pub amount: Money,
    /// Paid back by hand, outside the payment partner.
    pub manual: bool,
    /// Why the money was refunded.
    pub reason: String,
}

// ── Giao hàng, nhận tại cửa hàng ─────────────────────────────────────────────────────────────────

/// A request to ship an order.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct FulfillmentRequestedSnapshot {
    /// The order.
    pub order_id: Uuid,
    /// The tenant.
    pub tenant_id: Uuid,
    /// The organization unit that owns the order.
    pub org_id: Uuid,
    /// The channel of the order.
    pub channel: String,
    /// The shipment.
    pub fulfillment_id: Uuid,
    /// The shipment request, in the format of the `shipping` module.
    pub shipment: Value,
}

/// A request for a carrier to pick up returned items.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ReturnPickupSnapshot {
    /// The return.
    pub return_id: Uuid,
    /// The order.
    pub order_id: Uuid,
    /// The tenant.
    pub tenant_id: Uuid,
    /// The organization unit that owns the order.
    pub org_id: Uuid,
    /// The channel of the order.
    pub channel: String,
    /// The shipment request, in the format of the `shipping` module (direction `return`).
    pub shipment: Value,
}

/// One shipment that reached the buyer.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct FulfillmentDeliveredSnapshot {
    /// The order.
    pub order_id: Uuid,
    /// The organization unit that owns the order.
    pub org_id: Uuid,
    /// The shipment.
    pub fulfillment_id: Uuid,
    /// The units it carried.
    pub lines: Vec<DeliveredLine>,
}

/// Serial numbers recorded for a line whose goods already reached the buyer.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct LineSerialsSnapshot {
    /// The order.
    pub order_id: Uuid,
    /// The organization unit that owns the order.
    pub org_id: Uuid,
    /// The order line.
    pub line_id: Uuid,
    /// The key of the line.
    pub line_key: String,
    /// Units of the line now with the buyer.
    pub delivered_quantity: i64,
    /// Every serial of the line.
    pub serials: Vec<String>,
}

/// An order to collect in store.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct PickupSnapshot {
    /// The order.
    pub order_id: Uuid,
    /// The tenant.
    pub tenant_id: Uuid,
    /// The organization unit that owns the order.
    pub org_id: Uuid,
    /// The channel of the order.
    pub channel: String,
    /// The order number.
    pub number: String,
    /// The buyer's account; `null` for a guest.
    pub buyer_user_id: Option<Uuid>,
    /// The store where the order waits.
    pub pickup_org_id: Uuid,
    /// The code the buyer shows; set on `orders.pickup_ready` only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pickup_code: Option<String>,
    /// Until when the store holds the order.
    pub hold_until: Timestamp,
}

/// An order that was not collected in time.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct PickupExpiredSnapshot {
    /// The order.
    pub order_id: Uuid,
    /// The tenant.
    pub tenant_id: Uuid,
    /// The organization unit that owns the order.
    pub org_id: Uuid,
    /// The channel of the order.
    pub channel: String,
    /// The order number.
    pub number: String,
    /// The buyer's account; `null` for a guest.
    pub buyer_user_id: Option<Uuid>,
    /// `cancel_refund` (the order is cancelled and refunded) or `keep_waiting`.
    pub action: String,
}

// ── Đặt trước ─────────────────────────────────────────────────────────────────────────────────

/// A pre-order item that will arrive later than promised.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct PreorderDelayedSnapshot {
    /// The order.
    pub order_id: Uuid,
    /// The tenant.
    pub tenant_id: Uuid,
    /// The organization unit that owns the order.
    pub org_id: Uuid,
    /// The channel of the order.
    pub channel: String,
    /// The order number.
    pub number: String,
    /// The buyer's account; `null` for a guest.
    pub buyer_user_id: Option<Uuid>,
    /// The order line.
    pub line_id: Uuid,
    /// The variant.
    pub variant_id: Uuid,
    /// The SKU of the variant.
    pub sku: String,
    /// The day promised at purchase; `null` when none was promised.
    pub promised_on: Option<Date>,
    /// The day the item is now expected.
    pub expected_on: Date,
    /// The buyer may cancel for free.
    pub free_cancellation: bool,
}

/// A pre-order line that was cancelled.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct CancelledLine {
    /// The order line.
    pub line_id: Uuid,
    /// The variant.
    pub variant_id: Uuid,
    /// Units cancelled.
    pub quantity: i64,
    /// The key of the line.
    pub line_key: String,
}

/// Pre-order items cancelled from an order.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct PreorderCancelledSnapshot {
    /// The order.
    pub order_id: Uuid,
    /// The tenant.
    pub tenant_id: Uuid,
    /// The organization unit that owns the order.
    pub org_id: Uuid,
    /// The channel of the order.
    pub channel: String,
    /// The buyer's account; `null` for a guest.
    pub buyer_user_id: Option<Uuid>,
    /// Why the items were cancelled.
    pub reason: String,
    /// The lines cancelled.
    pub lines: Vec<CancelledLine>,
    /// The value of the cancelled items.
    pub amount: Money,
}

/// The balance of a pre-order paid in part that the buyer was asked to pay.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct PreorderBalanceRequestedSnapshot {
    /// The order.
    pub order_id: Uuid,
    /// The tenant.
    pub tenant_id: Uuid,
    /// The organization unit that owns the order.
    pub org_id: Uuid,
    /// The buyer's account; `null` for a guest.
    pub buyer_user_id: Option<Uuid>,
    /// The balance to pay.
    pub amount: Money,
    /// When the balance is due.
    pub due_at: Timestamp,
}

/// The balance of a pre-order paid in part that was not paid in time.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct PreorderBalanceOverdueSnapshot {
    /// The order.
    pub order_id: Uuid,
    /// The tenant.
    pub tenant_id: Uuid,
    /// The organization unit that owns the order.
    pub org_id: Uuid,
    /// The buyer's account; `null` for a guest.
    pub buyer_user_id: Option<Uuid>,
}

// ── Trả hàng ─────────────────────────────────────────────────────────────────────────────────

/// A line of a return request.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ReturnLineSnapshot {
    /// The order line.
    pub line_id: Uuid,
    /// The variant.
    pub variant_id: Uuid,
    /// Units to return.
    pub quantity: i64,
    /// A gift line added because the promotion lost its condition.
    pub gift: bool,
    /// Units received back; `null` until received.
    pub received: Option<i64>,
    /// `restock` or `damaged`; `null` until received.
    pub condition: Option<String>,
}

/// A request to return items of an order.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ReturnRequestedSnapshot {
    /// The return.
    pub return_id: Uuid,
    /// The order.
    pub order_id: Uuid,
    /// The tenant.
    pub tenant_id: Uuid,
    /// The organization unit that owns the order.
    pub org_id: Uuid,
    /// The channel of the order.
    pub channel: String,
    /// The return number.
    pub number: String,
    /// The number of the order.
    pub order_number: String,
    /// The reason the buyer gave.
    pub reason_code: String,
    /// `refund` or `exchange`.
    pub resolution: String,
    /// `pickup`, `drop_off` or `in_store`.
    pub return_method: String,
    /// How many photos came with the request (no photo IDs).
    pub photo_count: u64,
    /// How many days the return window lasts.
    pub window_days: i64,
    /// The items to return.
    pub lines: Vec<ReturnLineSnapshot>,
}

/// An item that went back to the shelf (or to the damaged stock).
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct RestockedLine {
    /// The variant.
    pub variant_id: Uuid,
    /// Units received.
    pub quantity: i64,
    /// `true` when the units can be sold again, `false` when damaged.
    pub sellable: bool,
    /// The serial numbers of the units; empty when not tracked.
    pub serials: Vec<String>,
}

/// Returned items that arrived back at the warehouse.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ReturnReceivedSnapshot {
    /// The return.
    pub return_id: Uuid,
    /// The order.
    pub order_id: Uuid,
    /// The tenant.
    pub tenant_id: Uuid,
    /// The organization unit that owns the order.
    pub org_id: Uuid,
    /// The channel of the order.
    pub channel: String,
    /// The warehouse that received the items.
    pub warehouse_org_id: Uuid,
    /// The items received.
    pub lines: Vec<RestockedLine>,
}

/// The status of a return before a change.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ReturnBefore {
    /// The status before.
    pub status: String,
}

/// A return after a change of status.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ReturnSnapshot {
    /// The return.
    pub return_id: Uuid,
    /// The order.
    pub order_id: Uuid,
    /// The tenant.
    pub tenant_id: Uuid,
    /// The organization unit that owns the order.
    pub org_id: Uuid,
    /// The channel of the order.
    pub channel: String,
    /// The return number.
    pub number: String,
    /// The status after.
    pub status: String,
    /// Why the return was rejected; `null` when it was not.
    pub reject_reason: Option<String>,
    /// The amount to refund; `null` until the items are received.
    pub refund: Option<Money>,
}

/// A return before and after a change of status.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ReturnStatusChange {
    /// The status before.
    pub before: ReturnBefore,
    /// The return after.
    pub after: ReturnSnapshot,
}

// ── Khác ─────────────────────────────────────────────────────────────────────────────────────

/// A line of an abandoned cart.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct CartLineSummary {
    /// The variant.
    pub variant_id: Uuid,
    /// Units in the cart.
    pub quantity: i64,
}

/// A cart the buyer left.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct CartSnapshot {
    /// The cart.
    pub cart_id: Uuid,
    /// The tenant.
    pub tenant_id: Uuid,
    /// The organization unit of the cart.
    pub org_id: Uuid,
    /// The buyer's account; `null` for a guest.
    pub buyer_user_id: Option<Uuid>,
    /// The currency of the cart.
    pub currency: String,
    /// The lines.
    pub lines: Vec<CartLineSummary>,
    /// When the cart last changed.
    pub updated_at: Timestamp,
}

/// Guest orders attached to the account of the buyer who proved the phone number.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ClaimedSnapshot {
    /// The tenant.
    pub tenant_id: Uuid,
    /// The buyer's account.
    pub buyer_user_id: Uuid,
    /// The orders attached.
    pub order_ids: Vec<Uuid>,
}

/// The buyer changed the delivery address of an order.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct AddressChangedSnapshot {
    /// The order.
    pub order_id: Uuid,
    /// The tenant.
    pub tenant_id: Uuid,
    /// The organization unit that owns the order.
    pub org_id: Uuid,
    /// The channel of the order.
    pub channel: String,
    /// The order number.
    pub number: String,
    /// Who changed it (`buyer`).
    pub by: String,
}

/// An electronic invoice linked to an order.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct InvoiceLinkedSnapshot {
    /// The order.
    pub order_id: Uuid,
    /// The tenant.
    pub tenant_id: Uuid,
    /// The organization unit that owns the order.
    pub org_id: Uuid,
    /// The channel of the order.
    pub channel: String,
    /// The invoice document.
    pub document_id: Uuid,
    /// The invoice number; `null` until the tax authority accepts it.
    pub invoice_number: Option<i64>,
    /// The status of the link.
    pub status: String,
    /// The unique reference of the link.
    pub reference: String,
}

/// A cash register shift that was closed.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ShiftClosedSnapshot {
    /// The shift.
    pub shift_id: Uuid,
    /// The tenant.
    pub tenant_id: Uuid,
    /// The organization unit of the register.
    pub org_id: Uuid,
    /// The register.
    pub register_code: String,
    /// The currency of the amounts.
    pub currency: String,
    /// Cash the register should hold, in the smallest unit; `null` when not computed.
    pub expected_cash_minor: Option<i64>,
    /// Cash counted, in the smallest unit; `null` when not counted.
    pub counted_cash_minor: Option<i64>,
    /// Counted minus expected, in the smallest unit; `null` when not computed.
    pub variance_minor: Option<i64>,
    /// Why the cash differs; `null` when it does not.
    pub variance_reason: Option<String>,
    /// Who approved the difference; `null` when nobody had to.
    pub approved_by: Option<Uuid>,
}

/// The rating of a product so far.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ProductRating {
    /// How many ratings.
    pub count: i64,
    /// The sum of the ratings.
    pub sum: i64,
}

/// A product review that was published.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ReviewPublishedSnapshot {
    /// The review.
    pub review_id: Uuid,
    /// The tenant.
    pub tenant_id: Uuid,
    /// The organization unit that owns the order.
    pub org_id: Uuid,
    /// The order.
    pub order_id: Uuid,
    /// The product.
    pub product_id: Uuid,
    /// The variant.
    pub variant_id: Uuid,
    /// The rating, 1 to 5.
    pub rating: i32,
    /// How many photos came with the review.
    pub photo_count: u64,
    /// The rating of the product after this review.
    pub product_rating: ProductRating,
}

/// The status of a review before a moderation.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ReviewBefore {
    /// The status before.
    pub status: String,
}

/// A product review after a moderation.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ReviewModeratedSnapshot {
    /// The review.
    pub review_id: Uuid,
    /// The tenant.
    pub tenant_id: Uuid,
    /// The organization unit that owns the order.
    pub org_id: Uuid,
    /// The product.
    pub product_id: Uuid,
    /// `published` or `hidden`.
    pub status: String,
    /// Why the review was hidden; `null` when it was reopened.
    pub reason: Option<String>,
    /// The moderator.
    pub moderator: Uuid,
    /// The author of the review.
    pub author_user_id: Uuid,
    /// The rating of the product after the moderation.
    pub product_rating: ProductRating,
}

/// A review before and after a moderation.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ReviewModeration {
    /// The status before.
    pub before: ReviewBefore,
    /// The review after.
    pub after: ReviewModeratedSnapshot,
}

/// A change of the cash-on-delivery block list.
#[derive(Debug, Clone, Serialize, Schema)]
#[serde(untagged)]
pub(crate) enum CodBlockSnapshot {
    /// A buyer was blocked.
    Blocked {
        /// The block.
        block_id: Uuid,
        /// The tenant.
        tenant_id: Uuid,
        /// Always `blocked`.
        action: String,
        /// Why the buyer was blocked.
        reason_code: String,
        /// When the block ends.
        expires_at: Timestamp,
    },
    /// A block was lifted.
    Lifted {
        /// The block.
        block_id: Uuid,
        /// The tenant.
        tenant_id: Uuid,
        /// Always `lifted`.
        action: String,
    },
}

/// The status of a warranty claim before a change.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ClaimBefore {
    /// The status before.
    pub status: String,
}

/// A warranty claim after a change of status.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ClaimSnapshot {
    /// The claim.
    pub claim_id: Uuid,
    /// The tenant.
    pub tenant_id: Uuid,
    /// The organization unit that owns the warranty.
    pub org_id: Uuid,
    /// The warranty.
    pub warranty_id: Uuid,
    /// The claim number.
    pub number: String,
    /// The status after.
    pub status: String,
    /// When the claim must be answered.
    pub due_at: Timestamp,
}

/// A warranty claim before and after a change. `before` is absent when the claim was opened.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ClaimChange {
    /// The status before.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<ClaimBefore>,
    /// The claim after.
    pub after: ClaimSnapshot,
}

/// An order imported from a channel that lacks stock.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct StockShortageSnapshot {
    /// The order.
    pub order_id: Uuid,
    /// The tenant.
    pub tenant_id: Uuid,
    /// The organization unit that owns the order.
    pub org_id: Uuid,
    /// The channel the order came from.
    pub channel: String,
}

event!(CartAbandoned, Change<CartSnapshot>, names::CART_ABANDONED);
event!(OrderPlaced, OrderChange, names::ORDER_PLACED);
event!(OrderConfirmed, OrderChange, names::ORDER_CONFIRMED);
event!(OrderStatusChanged, OrderChange, names::ORDER_STATUS_CHANGED);
event!(OrderCancelled, OrderChange, names::ORDER_CANCELLED);
event!(OrderDelivered, OrderChange, names::ORDER_DELIVERED);
event!(OrderCompleted, OrderChange, names::ORDER_COMPLETED);
event!(PaymentRecorded, Change<PaymentSnapshot>, names::PAYMENT_RECORDED);
event!(FulfillmentRequested, Change<FulfillmentRequestedSnapshot>, names::FULFILLMENT_REQUESTED);
event!(FulfillmentDelivered, Change<FulfillmentDeliveredSnapshot>, names::FULFILLMENT_DELIVERED);
event!(LineSerialsRecorded, Change<LineSerialsSnapshot>, names::LINE_SERIALS_RECORDED);
event!(RefundCompleted, Change<RefundSnapshot>, names::REFUND_COMPLETED);
event!(PickupReady, Change<PickupSnapshot>, names::PICKUP_READY);
event!(PreorderDelayed, Change<PreorderDelayedSnapshot>, names::PREORDER_DELAYED);
event!(PreorderCancelled, Change<PreorderCancelledSnapshot>, names::PREORDER_CANCELLED);
event!(PickupReminder, Change<PickupSnapshot>, names::PICKUP_REMINDER);
event!(PickupExpired, Change<PickupExpiredSnapshot>, names::PICKUP_EXPIRED);
event!(ReturnRequested, Change<ReturnRequestedSnapshot>, names::RETURN_REQUESTED);
event!(ReturnPickupRequested, Change<ReturnPickupSnapshot>, names::RETURN_PICKUP_REQUESTED);
event!(ReturnReceived, Change<ReturnReceivedSnapshot>, names::RETURN_RECEIVED);
event!(ReturnStatusChanged, ReturnStatusChange, names::RETURN_STATUS_CHANGED);
event!(DeliveryAddressChanged, Change<AddressChangedSnapshot>, names::DELIVERY_ADDRESS_CHANGED);
event!(OrdersClaimed, Change<ClaimedSnapshot>, names::ORDERS_CLAIMED);
event!(InvoiceLinked, Change<InvoiceLinkedSnapshot>, names::INVOICE_LINKED);
event!(PosShiftClosed, Change<ShiftClosedSnapshot>, names::POS_SHIFT_CLOSED);
event!(ReviewPublished, Change<ReviewPublishedSnapshot>, names::REVIEW_PUBLISHED);
event!(ReviewModerated, ReviewModeration, names::REVIEW_MODERATED);
event!(CodBlockChanged, Change<CodBlockSnapshot>, names::COD_BLOCK_CHANGED);
event!(WarrantyClaimChanged, ClaimChange, names::WARRANTY_CLAIM_CHANGED);
event!(
    PreorderBalanceRequested,
    Change<PreorderBalanceRequestedSnapshot>,
    names::PREORDER_BALANCE_REQUESTED
);
event!(
    PreorderBalanceOverdue,
    Change<PreorderBalanceOverdueSnapshot>,
    names::PREORDER_BALANCE_OVERDUE
);
event!(StockShortage, Change<StockShortageSnapshot>, names::STOCK_SHORTAGE);

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        EventInfo::of::<OrderPlaced>( "An order was placed (pending payment or confirmed).")
            .about_unit(),
        EventInfo::of::<OrderConfirmed>(
            "An order was confirmed (paid, cash on delivery accepted, point of sale or channel); \
             holds of stock and promotions are confirmed.",
        )
        .about_unit(),
        EventInfo::of::<OrderStatusChanged>( "The status of an order changed (any change).")
            .about_unit(),
        EventInfo::of::<OrderCancelled>(
            "An order was cancelled; holds of stock and promotions are released.",
        )
        .about_unit(),
        EventInfo::of::<OrderDelivered>( "An order was delivered to the buyer.").about_unit(),
        EventInfo::of::<OrderCompleted>(
            "An order was completed: the return window ended with nothing open.",
        )
        .about_unit(),
        EventInfo::of::<FulfillmentRequested>(
            "A shipment was requested for an order; `after.shipment` is the shipment request.",
        )
        .about_unit(),
        EventInfo::of::<FulfillmentDelivered>(
            "One shipment of an order reached the buyer; `after.lines` are the units it carried.",
        )
        .about_unit(),
        EventInfo::of::<LineSerialsRecorded>(
            "Serial numbers were recorded for an order line whose goods already reached the buyer.",
        )
        .about_unit(),
        EventInfo::of::<ReturnPickupRequested>(
            "A carrier pickup was requested for a return; `after.shipment` is the shipment request.",
        )
        .about_unit(),
        EventInfo::of::<StockShortage>( "An order imported from a channel lacks stock.")
            .about_unit(),
        EventInfo::of::<PaymentRecorded>(
            "A payment of an order was recorded. `late: true`: it arrived after the order was cancelled \
             and is refunded. `superseded: true`: it is an attempt replaced by a newer one; it does not \
             count towards the order and is refunded through the payment partner.",
        )
        .about_unit(),
        EventInfo::of::<RefundCompleted>( "A refund of an order was completed.").about_unit(),
        EventInfo::of::<ReturnRequested>( "A buyer asked to return items of an order.")
            .about_unit(),
        EventInfo::of::<ReturnReceived>(
            "Returned items arrived back at the warehouse (restocked or damaged).",
        )
        .about_unit(),
        EventInfo::of::<ReturnStatusChanged>(
            "A return changed status (approved, rejected, received, refunded or closed).",
        )
        .about_unit(),
        EventInfo::of::<PickupReady>(
            "An order to collect in store is ready; `after.pickup_code` is the code to show.",
        )
        .about_unit(),
        EventInfo::of::<PickupReminder>(
            "An order waiting in store will stop being held within 24 hours.",
        )
        .about_unit(),
        EventInfo::of::<PickupExpired>(
            "An order waiting in store was not collected in time.",
        )
        .about_unit(),
        EventInfo::of::<PreorderDelayed>(
            "A pre-order item will arrive later than promised; the buyer may cancel for free.",
        )
        .about_unit(),
        EventInfo::of::<PreorderCancelled>(
            "Pre-order items not yet arrived were cancelled from an order and refunded.",
        )
        .about_unit(),
        EventInfo::of::<DeliveryAddressChanged>(
            "The buyer changed the delivery address of an order before it left the warehouse.",
        )
        .about_unit(),
        EventInfo::of::<OrdersClaimed>(
            "Guest orders were attached to the account of the buyer who proved the phone number.",
        )
        .about_tenant(),
        EventInfo::of::<InvoiceLinked>( "An electronic invoice was linked to an order.")
            .about_unit(),
        EventInfo::of::<CartAbandoned>( "A buyer left a cart without placing an order.")
            .about_unit(),
        EventInfo::of::<ReviewPublished>( "A product review was published.").about_unit(),
        EventInfo::of::<ReviewModerated>( "A product review was hidden or reopened.")
            .about_unit(),
        EventInfo::of::<PosShiftClosed>( "A cash register shift was closed.").about_unit(),
        EventInfo::of::<CodBlockChanged>( "The cash-on-delivery block list changed.")
            .about_tenant(),
        EventInfo::of::<WarrantyClaimChanged>( "A warranty claim changed status.")
            .about_unit(),
        EventInfo::of::<PreorderBalanceRequested>(
            "The buyer was asked to pay the balance of a pre-order paid in part.",
        )
        .about_unit(),
        EventInfo::of::<PreorderBalanceOverdue>(
            "The balance of a pre-order paid in part was not paid in time.",
        )
        .about_unit(),
    ]
}

/// Số liệu cho báo cáo gộp (bước 38): doanh số đơn đã xác nhận và tiền đã hoàn, theo kênh.
pub(crate) const SALES_TOTAL: autoxide_kernel::unstable::report::FactKind =
    autoxide_kernel::unstable::report::FactKind::new(
        "orders.sales_total",
        "Total of the orders confirmed (paid, cash on delivery accepted, point of sale or channel), \
         in the currency of each order; dimension `channel` is `web`, `pos` or a channel code.",
        autoxide_kernel::unstable::report::Measure::Amount,
        &["channel"],
    );

pub(crate) const SALES_COUNT: autoxide_kernel::unstable::report::FactKind =
    autoxide_kernel::unstable::report::FactKind::new(
        "orders.sales_count",
        "Number of orders confirmed; dimension `channel`.",
        autoxide_kernel::unstable::report::Measure::Quantity,
        &["channel"],
    );

pub(crate) const REFUNDED_TOTAL: autoxide_kernel::unstable::report::FactKind =
    autoxide_kernel::unstable::report::FactKind::new(
        "orders.refunded_total",
        "Money refunded to buyers, in the currency of each order; dimension `channel`.",
        autoxide_kernel::unstable::report::Measure::Amount,
        &["channel"],
    );

pub(crate) fn facts() -> Vec<autoxide_kernel::unstable::report::FactSource> {
    vec![
        autoxide_kernel::unstable::report::FactSource::new(
            names::ORDER_CONFIRMED,
            vec![SALES_TOTAL, SALES_COUNT],
            confirmed_facts,
        ),
        autoxide_kernel::unstable::report::FactSource::new(
            names::REFUND_COMPLETED,
            vec![REFUNDED_TOTAL],
            refunded_facts,
        ),
    ]
}

fn channel_of(after: &Value) -> String {
    after.get("channel").and_then(Value::as_str).unwrap_or("web").to_owned()
}

/// `orders.order_confirmed` → tổng tiền và một đơn, theo kênh.
fn confirmed_facts(
    event: &autoxide_kernel::event::Delivered,
) -> Result<Vec<autoxide_kernel::unstable::report::Fact>, autoxide_kernel::error::Error> {
    use autoxide_kernel::unstable::report::{Fact, money_field, org_field};
    let after = &event.payload["after"];
    let org = org_field(after);
    let channel = channel_of(after);
    let mut facts = Vec::new();
    if let Some(total) = money_field(after, "total")? {
        facts.push(
            Fact::new(SALES_TOTAL.kind, event.occurred_at)
                .org(org)
                .amount(total)
                .dimension("channel", channel.clone()),
        );
    }
    facts.push(
        Fact::new(SALES_COUNT.kind, event.occurred_at)
            .org(org)
            .quantity(1)
            .dimension("channel", channel),
    );
    Ok(facts)
}

/// `orders.refund_completed` → số tiền hoàn, theo kênh.
fn refunded_facts(
    event: &autoxide_kernel::event::Delivered,
) -> Result<Vec<autoxide_kernel::unstable::report::Fact>, autoxide_kernel::error::Error> {
    use autoxide_kernel::unstable::report::{Fact, money_field, org_field};
    let after = &event.payload["after"];
    let Some(amount) = money_field(after, "amount")? else { return Ok(Vec::new()) };
    Ok(vec![
        Fact::new(REFUNDED_TOTAL.kind, event.occurred_at)
            .org(org_field(after))
            .amount(amount)
            .dimension("channel", channel_of(after)),
    ])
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

    fn order(id: Uuid, tenant: Uuid, org: Uuid) -> OrderSnapshot {
        OrderSnapshot {
            order_id: id,
            tenant_id: tenant,
            org_id: org,
            channel: "web".to_owned(),
            number: "DH-1".to_owned(),
            status: "confirmed".to_owned(),
            payment_status: "paid".to_owned(),
            payment_method: "bank".to_owned(),
            funds_flow: "direct".to_owned(),
            buyer_user_id: None,
            buyer_key: None,
            placed_at: Timestamp::now(),
            hold_reference: format!("orders:{id}"),
            total: vnd(100),
            paid: vnd(100),
            goods_paid: vnd(90),
            lines: Vec::new(),
            cause: None,
            delivered_lines: None,
        }
    }

    /// Đơn: `before` chỉ có khi chuyển trạng thái; `cause` và `delivered_lines` vắng khi không có.
    #[test]
    fn don_giu_nguyen_json() {
        let (id, tenant, org, variant) =
            (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let snapshot = order(id, tenant, org);
        let base = value(&snapshot);
        assert_eq!(base["order_id"], json!(id));
        assert_eq!(base["buyer_user_id"], Value::Null);
        assert_eq!(base["buyer_key"], Value::Null);
        assert_eq!(base["total"], json!({"amount": "100", "currency": "VND"}));
        assert!(base.get("cause").is_none() && base.get("delivered_lines").is_none());

        let placed = OrderPlaced(OrderChange { before: None, after: snapshot.clone() });
        assert_eq!(value(&placed), json!({"after": base}));

        let mut after = snapshot;
        after.cause = Some("paid".to_owned());
        after.delivered_lines = Some(vec![DeliveredLine {
            line_key: "l1".to_owned(),
            variant_id: variant,
            quantity: 1,
            delivered_quantity: 2,
            serials: vec!["S1".to_owned()],
        }]);
        let delivered = OrderDelivered(OrderChange {
            before: Some(OrderBefore { order_id: id, status: "shipping".to_owned() }),
            after,
        });
        let json = value(&delivered);
        assert_eq!(json["before"], json!({"order_id": id, "status": "shipping"}));
        assert_eq!(json["after"]["cause"], json!("paid"));
        assert_eq!(
            json["after"]["delivered_lines"],
            json!([{"line_key": "l1", "variant_id": variant, "quantity": 1,
                    "delivered_quantity": 2, "serials": ["S1"]}])
        );
    }

    /// `superseded` chỉ có khi `true`; khối COD hai hình dạng; nhắc nhận hàng không có mã.
    #[test]
    fn payload_con_lai_giu_nguyen_json() {
        let (order_id, org, payment, block, tenant) =
            (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let payment_json = |superseded| {
            value(&PaymentRecorded(Change::created(PaymentSnapshot {
                order_id,
                org_id: org,
                payment_id: payment,
                amount: vnd(5),
                late: false,
                superseded,
            })))
        };
        assert_eq!(
            payment_json(false),
            json!({"after": {"order_id": order_id, "org_id": org, "payment_id": payment,
                "amount": {"amount": "5", "currency": "VND"}, "late": false}})
        );
        assert_eq!(payment_json(true)["after"]["superseded"], json!(true));

        assert_eq!(
            value(&CodBlockChanged(Change::created(CodBlockSnapshot::Lifted {
                block_id: block,
                tenant_id: tenant,
                action: "lifted".to_owned(),
            }))),
            json!({"after": {"block_id": block, "tenant_id": tenant, "action": "lifted"}})
        );
        let expires = Timestamp::now();
        let blocked = value(&CodBlockChanged(Change::created(CodBlockSnapshot::Blocked {
            block_id: block,
            tenant_id: tenant,
            action: "blocked".to_owned(),
            reason_code: "refused".to_owned(),
            expires_at: expires,
        })));
        assert_eq!(blocked["after"]["reason_code"], json!("refused"));
        assert_eq!(blocked["after"]["expires_at"], json!(expires));

        let pickup = |code: Option<&str>| PickupSnapshot {
            order_id,
            tenant_id: tenant,
            org_id: org,
            channel: "web".to_owned(),
            number: "DH-1".to_owned(),
            buyer_user_id: None,
            pickup_org_id: org,
            pickup_code: code.map(str::to_owned),
            hold_until: expires,
        };
        assert_eq!(
            value(&PickupReady(Change::created(pickup(Some("123456")))))["after"]["pickup_code"],
            json!("123456")
        );
        let reminder = value(&PickupReminder(Change::created(pickup(None))));
        assert!(reminder["after"].get("pickup_code").is_none());
        assert_eq!(reminder["after"]["buyer_user_id"], Value::Null);

        // Trả hàng: `before` luôn có; `refund` / `reject_reason` null khi chưa có.
        let changed = value(&ReturnStatusChanged(ReturnStatusChange {
            before: ReturnBefore { status: "requested".to_owned() },
            after: ReturnSnapshot {
                return_id: payment,
                order_id,
                tenant_id: tenant,
                org_id: org,
                channel: "web".to_owned(),
                number: "TH-1".to_owned(),
                status: "approved".to_owned(),
                reject_reason: None,
                refund: None,
            },
        }));
        assert_eq!(changed["before"], json!({"status": "requested"}));
        assert_eq!(changed["after"]["refund"], Value::Null);
        assert_eq!(changed["after"]["reject_reason"], Value::Null);

        // Bảo hành: `before` vắng khi vừa mở yêu cầu.
        let claim = |before| {
            value(&WarrantyClaimChanged(ClaimChange {
                before,
                after: ClaimSnapshot {
                    claim_id: block,
                    tenant_id: tenant,
                    org_id: org,
                    warranty_id: payment,
                    number: "BH-1".to_owned(),
                    status: "open".to_owned(),
                    due_at: expires,
                },
            }))
        };
        assert!(claim(None).get("before").is_none());
        assert_eq!(
            claim(Some(ClaimBefore { status: "new".to_owned() }))["before"],
            json!({"status": "new"})
        );
    }
}
