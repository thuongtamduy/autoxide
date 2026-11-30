//! Bảng `customers_groups`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_groups", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub name: String,
    pub description: Option<String>,
    pub kind: String,
    pub rule: Option<String>,
    pub price_group: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
