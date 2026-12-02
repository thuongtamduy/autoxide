//! Bảng `orders_delivery_outcomes`: kết quả giao của một đơn theo khoá liên hệ người mua (chống bom hàng COD).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_delivery_outcomes", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub order_id: Uuid,
    pub buyer_key: String,
    pub outcome: String,
    pub recorded_at: Timestamp,
}
