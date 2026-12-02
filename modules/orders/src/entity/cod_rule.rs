//! Bảng `orders_cod_rules`: quy tắc buộc trả trước khi rủi ro cao, có ngày hiệu lực.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_cod_rules", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub min_orders: i32,
    pub max_fail_ratio_bp: i32,
    pub max_order_value_minor: Option<i64>,
    pub currency: Option<String>,
    pub action: String,
    pub effective_from: Timestamp,
    pub effective_to: Option<Timestamp>,
    pub created_by: Uuid,
    pub created_at: Timestamp,
}
