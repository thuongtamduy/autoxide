//! Bảng `customers_loyalty_rules`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_loyalty_rules", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub earn_per_minor: i64,
    pub points_per_unit: i64,
    pub point_value_minor: i64,
    pub currency: String,
    pub points_valid_months: i32,
    pub min_redeem_points: i64,
    pub max_redeem_ratio_bp: i32,
    pub effective_from: Timestamp,
    pub created_at: Timestamp,
}
