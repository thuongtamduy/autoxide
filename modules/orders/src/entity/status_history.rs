//! Bảng `orders_status_history`: một lần đổi trạng thái của đơn (chỉ thêm).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_status_history", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub order_id: Uuid,
    pub from_status: Option<String>,
    pub to_status: String,
    pub cause: String,
    pub actor_id: Option<Uuid>,
    pub reason: Option<String>,
    pub at: Timestamp,
}
