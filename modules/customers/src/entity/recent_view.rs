//! Bảng `customers_recent_views`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Khoá chính (`tenant_id`, `profile_id`, `product_id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_recent_views", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub profile_id: Uuid,
    pub product_id: Uuid,
    pub viewed_at: Timestamp,
}
