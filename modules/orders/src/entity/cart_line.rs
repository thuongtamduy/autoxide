//! Bảng `orders_cart_lines`: một biến thể trong giỏ. Giá không lưu: luôn tính lại ở máy chủ.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_cart_lines", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub cart_id: Uuid,
    pub variant_id: Uuid,
    pub quantity: i64,
    pub added_at: Timestamp,
    pub updated_at: Timestamp,
}
