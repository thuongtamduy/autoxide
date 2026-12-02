//! Bảng `bookings_slots`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "bookings_slots", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub resource_id: Uuid,
    pub slot_start: Timestamp,
    pub booking_id: Option<Uuid>,
    pub session_id: Option<Uuid>,
}
