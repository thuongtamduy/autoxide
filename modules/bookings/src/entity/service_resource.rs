//! Bảng `bookings_service_resources`.

use autoxide_kernel::db::{Record, TenantKey};
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "bookings_service_resources", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub service_id: Uuid,
    pub resource_id: Uuid,
    pub role: String,
}
