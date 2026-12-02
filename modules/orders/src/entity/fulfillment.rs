//! Bảng `orders_fulfillments`: một lần giao của đơn.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_fulfillments", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub order_id: Uuid,
    pub request_key: String,
    pub lines: String,
    pub status: String,
    pub cod_collected_minor: Option<i64>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
