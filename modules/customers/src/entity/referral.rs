//! Bảng `customers_referrals`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_referrals", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub referrer_profile_id: Uuid,
    pub referee_profile_id: Uuid,
    pub status: String,
    pub reason: Option<String>,
    pub qualifying_order_id: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
