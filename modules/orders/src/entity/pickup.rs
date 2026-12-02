//! Bảng `orders_pickups`: đơn nhận tại cửa hàng đã sẵn sàng.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_pickups", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub order_id: Uuid,
    pub pickup_org_id: Uuid,
    pub status: String,
    pub code: String,
    pub ready_at: Timestamp,
    pub hold_until: Timestamp,
    pub reminded_at: Option<Timestamp>,
    pub handed_over_at: Option<Timestamp>,
    pub handed_over_to: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
