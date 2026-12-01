//! Bảng `customers_wishlist_alert_queue`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Khoá chính (`tenant_id`, `profile_id`, `product_id`, `variant_key`, `kind`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_wishlist_alert_queue", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub profile_id: Uuid,
    pub product_id: Uuid,
    pub variant_key: String,
    pub kind: String,
    pub variant_id: Option<Uuid>,
    pub price_minor: Option<i64>,
    pub currency: Option<String>,
    pub queued_at: Timestamp,
}
