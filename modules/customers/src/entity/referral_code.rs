//! Bảng `customers_referral_codes`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Khoá chính (`tenant_id`, `profile_id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_referral_codes", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub profile_id: Uuid,
    pub code: String,
    pub created_at: Timestamp,
}
