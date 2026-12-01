//! Bảng `customers_tiers`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_tiers", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub code: String,
    pub name: String,
    pub threshold_minor: i64,
    pub currency: String,
    pub earn_multiplier_bp: i32,
    pub rank: i32,
    pub effective_from: Timestamp,
    pub created_at: Timestamp,
}
