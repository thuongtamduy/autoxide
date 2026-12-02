//! Bảng `orders_pos_sales`: lượt bán tại quầy theo `reference` của máy quầy (chống trùng).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_pos_sales", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub shift_id: Uuid,
    pub reference: String,
    pub fingerprint: String,
    pub order_id: Uuid,
    pub cash_minor: i64,
    pub created_at: Timestamp,
}
