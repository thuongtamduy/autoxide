//! Bảng `customers_store_credits`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Khoá chính (`tenant_id`, `profile_id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_store_credits", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub profile_id: Uuid,
    pub balance_minor: i64,
    pub currency: String,
    pub updated_at: Timestamp,
}
