//! Bảng `bookings_schedules`.

use autoxide_kernel::db::{Record, TenantKey};
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "bookings_schedules", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub resource_id: Uuid,
    pub weekday: i16,
    pub start_minute: i32,
    pub end_minute: i32,
}
