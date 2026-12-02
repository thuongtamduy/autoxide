//! Bảng `orders_cod_blocks`: người mua không được trả khi nhận hàng, có lý do và hạn.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_cod_blocks", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub buyer_key: String,
    pub reason_code: String,
    pub note: Option<String>,
    pub expires_at: Timestamp,
    pub created_by: Uuid,
    pub created_at: Timestamp,
    pub lifted_by: Option<Uuid>,
    pub lifted_at: Option<Timestamp>,
}
