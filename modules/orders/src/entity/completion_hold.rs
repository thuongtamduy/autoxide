//! Bảng `orders_completion_holds`: một lý do hoãn hoàn tất đơn (tranh chấp, trả hàng).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_completion_holds", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub order_id: Uuid,
    pub reference: String,
    pub created_at: Timestamp,
}
