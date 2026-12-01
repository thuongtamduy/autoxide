//! Bảng `customers_points_lots`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_points_lots", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub profile_id: Uuid,
    pub earned: i64,
    pub remaining: i64,
    pub held: i64,
    pub value_minor_per_point: i64,
    pub currency: String,
    pub expires_at: Timestamp,
    pub source_ref: String,
    pub created_at: Timestamp,
}
