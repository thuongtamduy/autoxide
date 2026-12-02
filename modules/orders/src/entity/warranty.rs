//! Bảng `orders_warranties`: bảo hành của một dòng đơn (hay một serial), có hạn.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_warranties", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub order_id: Uuid,
    pub order_line_id: Uuid,
    pub product_id: Uuid,
    pub variant_id: Uuid,
    pub serial: Option<String>,
    pub serial_key: String,
    pub buyer_user_id: Option<Uuid>,
    pub buyer_key: Option<String>,
    pub starts_at: Timestamp,
    pub ends_at: Timestamp,
    pub status: String,
    pub created_at: Timestamp,
}
