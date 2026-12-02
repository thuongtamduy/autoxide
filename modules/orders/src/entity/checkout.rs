//! Bảng `orders_checkouts`: một lượt đặt hàng (chống trùng theo `Idempotency-Key`, giữ chỗ).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_checkouts", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub owner_key: String,
    pub reference: String,
    pub fingerprint: String,
    pub cart_id: Uuid,
    pub state: String,
    pub failure_code: Option<String>,
    pub holds: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
