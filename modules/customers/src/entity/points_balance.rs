//! Bảng `customers_points_balances`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Khoá chính (`tenant_id`, `profile_id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_points_balances", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub profile_id: Uuid,
    pub balance: i64,
    pub held: i64,
    pub updated_at: Timestamp,
}
