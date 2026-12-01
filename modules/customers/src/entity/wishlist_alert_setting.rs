//! Bảng `customers_wishlist_alert_settings`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Khoá chính (`tenant_id`, `profile_id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_wishlist_alert_settings", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub profile_id: Uuid,
    pub user_id: Uuid,
    pub back_in_stock: bool,
    pub price_drop: bool,
    pub updated_at: Timestamp,
}
