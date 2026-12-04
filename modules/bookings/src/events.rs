//! Event module `bookings` phát. Cùng hình dạng `{"before": …, "after": …}` với mọi module (audit
//! ghi "trước / sau" từ đó). Event ghi CÙNG transaction với thay đổi.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

/// A bookable service, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ServiceSnapshot {
    /// The organization unit that owns the service.
    pub org_id: Uuid,
    /// The name.
    pub name: String,
    /// How long one booking lasts.
    pub duration_minutes: i32,
    /// Time kept free before a booking.
    pub buffer_before_minutes: i32,
    /// Time kept free after a booking.
    pub buffer_after_minutes: i32,
    /// The price, in minor units.
    pub price_minor: i64,
    /// The currency of the price.
    pub currency: String,
    /// How the deposit is worked out (`none`, `fixed` or `percent`).
    pub deposit_kind: String,
    /// The deposit amount or percentage.
    pub deposit_value: i64,
    /// How many seats one slot has.
    pub capacity: i32,
    /// Whether the service can be booked.
    pub active: bool,
    /// The resources that may perform the service.
    pub performers: Vec<Uuid>,
    /// The resources a booking needs together (rooms, equipment).
    pub required: Vec<Uuid>,
}

/// A staff member, room or piece of equipment, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ResourceSnapshot {
    /// The organization unit that owns the resource.
    pub org_id: Uuid,
    /// `staff`, `room` or `equipment`.
    pub kind: String,
    /// The name.
    pub name: String,
    /// The staff member's account; `null` for a room or equipment.
    pub user_id: Option<Uuid>,
    /// Whether the resource can be booked.
    pub active: bool,
}

/// The weekly schedule of a resource.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ScheduleSnapshot {
    /// The organization unit that owns the resource.
    pub org_id: Uuid,
    /// The working ranges, each `[weekday, start_minute, end_minute]`.
    pub ranges: Vec<(i16, i32, i32)>,
}

/// Time off or an extra shift.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ExceptionSnapshot {
    /// The exception.
    pub id: Uuid,
    /// The organization unit that owns the resource.
    pub org_id: Uuid,
    /// `off` or `extra`.
    pub kind: String,
    /// When it starts.
    pub starts_at: Timestamp,
    /// When it ends.
    pub ends_at: Timestamp,
    /// Why (empty when no reason was given).
    pub reason: String,
}

/// A booking, as events tell it. No phone number or email.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct BookingSnapshot {
    /// The organization unit.
    pub org_id: Uuid,
    /// The status of the booking.
    pub status: String,
    /// The service.
    pub service_id: Uuid,
    /// The main resource.
    pub resource_id: Uuid,
    /// When the booking starts.
    pub starts_at: Timestamp,
    /// When it ends.
    pub ends_at: Timestamp,
    /// How many seats it takes.
    pub seats: i32,
    /// The customer's account; `null` for a guest.
    pub customer_user_id: Option<Uuid>,
    /// The deposit, in minor units.
    pub deposit_minor: i64,
    /// The currency of the deposit.
    pub currency: String,
    /// The status of the deposit.
    pub deposit_status: String,
    /// The part of the deposit refunded, in minor units.
    pub refund_minor: i64,
}

/// Một loại event: hằng `EventInfo` + kiểu mang `Change<Snapshot>`.
macro_rules! events {
    ($( $info:ident, $kind:ident, $snapshot:ident, $name:literal, $description:literal; )*) => {
        $(
            // Event nào cũng về một đơn vị: bản ghi mang `org_id`, hay thuộc nguồn lực (lịch, ngày nghỉ) mang nó.
            pub(crate) const $info: EventInfo = EventInfo::of::<$kind>($description).about_unit();

            /// Payload of this event: the record before and after the change.
            #[derive(Debug, Serialize, Schema)]
            pub(crate) struct $kind(pub Change<$snapshot>);

            impl Event for $kind {
                const NAME: &'static str = $name;
            }
        )*

        pub(crate) fn all() -> Vec<EventInfo> {
            vec![$($info),*]
        }
    };
}

events! {
    SERVICE_CREATED, ServiceCreated, ServiceSnapshot, "bookings.service_created", "A bookable service was created.";
    SERVICE_UPDATED, ServiceUpdated, ServiceSnapshot, "bookings.service_updated", "A bookable service changed.";
    RESOURCE_CREATED, ResourceCreated, ResourceSnapshot, "bookings.resource_created", "A staff member, room or equipment was added.";
    RESOURCE_UPDATED, ResourceUpdated, ResourceSnapshot, "bookings.resource_updated", "A staff member, room or equipment changed.";
    SCHEDULE_REPLACED, ScheduleReplaced, ScheduleSnapshot, "bookings.schedule_replaced", "The weekly schedule of a resource was replaced.";
    EXCEPTION_CREATED, ExceptionCreated, ExceptionSnapshot, "bookings.exception_created", "Time off or an extra shift was added.";
    EXCEPTION_DELETED, ExceptionDeleted, ExceptionSnapshot, "bookings.exception_deleted", "Time off or an extra shift was removed.";
    BOOKING_CREATED, BookingCreated, BookingSnapshot, "bookings.booking_created", "A booking was made (held, pending or confirmed).";
    BOOKING_CONFIRMED, BookingConfirmed, BookingSnapshot, "bookings.booking_confirmed", "A booking was confirmed (deposit paid or approved).";
    BOOKING_CANCELLED, BookingCancelled, BookingSnapshot, "bookings.booking_cancelled", "A booking was cancelled.";
    BOOKING_RESCHEDULED, BookingRescheduled, BookingSnapshot, "bookings.booking_rescheduled", "A booking moved to another time or resource.";
    BOOKING_CHECKED_IN, BookingCheckedIn, BookingSnapshot, "bookings.booking_checked_in", "The customer arrived.";
    BOOKING_NO_SHOW, BookingNoShow, BookingSnapshot, "bookings.booking_no_show", "The customer did not come.";
    BOOKING_COMPLETED, BookingCompleted, BookingSnapshot, "bookings.booking_completed", "The service was given.";
    BOOKING_EXPIRED, BookingExpired, BookingSnapshot, "bookings.booking_expired", "A held booking was released because the deposit was not paid in time.";
}

pub(crate) fn service_subject(id: Uuid) -> Option<String> {
    Some(format!("bookings.service:{id}"))
}

pub(crate) fn resource_subject(id: Uuid) -> Option<String> {
    Some(format!("bookings.resource:{id}"))
}

pub(crate) fn booking_subject(id: Uuid) -> Option<String> {
    Some(format!("bookings.booking:{id}"))
}

#[cfg(test)]
mod tests {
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
        let (org, service, resource, user) =
            (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let at = Timestamp::now();
        let booking = |status: &str| BookingSnapshot {
            org_id: org,
            status: status.to_owned(),
            service_id: service,
            resource_id: resource,
            starts_at: at,
            ends_at: at,
            seats: 2,
            customer_user_id: None,
            deposit_minor: 100,
            currency: "VND".to_owned(),
            deposit_status: "paid".to_owned(),
            refund_minor: 0,
        };
        let booking_json = |status: &str| {
            json!({"org_id": org, "status": status, "service_id": service,
                "resource_id": resource, "starts_at": at, "ends_at": at, "seats": 2,
                "customer_user_id": null, "deposit_minor": 100, "currency": "VND",
                "deposit_status": "paid", "refund_minor": 0})
        };
        assert_eq!(
            value(&BookingCreated(Change::created(booking("held")))),
            json!({"after": booking_json("held")})
        );
        assert_eq!(
            value(&BookingConfirmed(Change::updated(booking("held"), booking("confirmed")))),
            json!({"before": booking_json("held"), "after": booking_json("confirmed")})
        );
        let service_snapshot = ServiceSnapshot {
            org_id: org,
            name: "Cut".to_owned(),
            duration_minutes: 30,
            buffer_before_minutes: 0,
            buffer_after_minutes: 5,
            price_minor: 200,
            currency: "VND".to_owned(),
            deposit_kind: "none".to_owned(),
            deposit_value: 0,
            capacity: 1,
            active: true,
            performers: vec![resource],
            required: vec![],
        };
        assert_eq!(
            value(&ServiceCreated(Change::created(service_snapshot))),
            json!({"after": {"org_id": org, "name": "Cut", "duration_minutes": 30,
                "buffer_before_minutes": 0, "buffer_after_minutes": 5, "price_minor": 200,
                "currency": "VND", "deposit_kind": "none", "deposit_value": 0, "capacity": 1,
                "active": true, "performers": [resource], "required": []}})
        );
        let resource_snapshot = ResourceSnapshot {
            org_id: org,
            kind: "staff".to_owned(),
            name: "An".to_owned(),
            user_id: Some(user),
            active: true,
        };
        assert_eq!(
            value(&ResourceCreated(Change::created(resource_snapshot))),
            json!({"after": {"org_id": org, "kind": "staff", "name": "An", "user_id": user,
                "active": true}})
        );
        // Lịch tuần: mỗi khoảng là mảng ba số `[thứ, phút bắt đầu, phút kết thúc]`.
        let schedule = |ranges: Vec<(i16, i32, i32)>| ScheduleSnapshot { org_id: org, ranges };
        assert_eq!(
            value(&ScheduleReplaced(Change::updated(
                schedule(vec![]),
                schedule(vec![(1, 540, 1020)])
            ))),
            json!({"before": {"org_id": org, "ranges": []},
                   "after": {"org_id": org, "ranges": [[1, 540, 1020]]}})
        );
        let exception = ExceptionSnapshot {
            id: resource,
            org_id: org,
            kind: "off".to_owned(),
            starts_at: at,
            ends_at: at,
            reason: String::new(),
        };
        assert_eq!(
            value(&ExceptionDeleted(Change::deleted(exception))),
            json!({"before": {"id": resource, "org_id": org, "kind": "off", "starts_at": at,
                "ends_at": at, "reason": ""}})
        );
    }
}
