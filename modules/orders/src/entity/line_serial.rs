//! Bảng `orders_line_serials`: số serial của dòng đơn ghi khi chuẩn bị hàng (mở bảo hành theo serial).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_line_serials", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub order_id: Uuid,
    pub line_id: Uuid,
    pub serial: String,
    pub created_at: Timestamp,
}
