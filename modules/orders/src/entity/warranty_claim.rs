//! Bảng `orders_warranty_claims`: phiếu tiếp nhận bảo hành và trạng thái xử lý.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_warranty_claims", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub warranty_id: Uuid,
    pub org_id: Uuid,
    pub number: String,
    pub status: String,
    pub issue: String,
    pub resolution: Option<String>,
    pub due_at: Timestamp,
    pub created_by: Uuid,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
