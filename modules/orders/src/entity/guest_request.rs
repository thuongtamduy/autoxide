//! Bảng `orders_guest_requests`: thao tác vãng lai đã làm theo `Idempotency-Key` (gọi lại không làm
//! hai lần; lớp idempotency HTTP của kernel bỏ qua request chưa đăng nhập).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_guest_requests", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub order_id: Uuid,
    pub action: String,
    pub reference: String,
    pub fingerprint: String,
    pub created_at: Timestamp,
}
