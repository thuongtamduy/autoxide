//! Bảng `customers_referral_rules`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_referral_rules", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub referrer_points: i64,
    pub referee_points: i64,
    pub referrer_promotion_id: Option<Uuid>,
    pub referee_promotion_id: Option<Uuid>,
    pub min_first_order_minor: i64,
    pub currency: String,
    pub effective_from: Timestamp,
    pub created_at: Timestamp,
}
