//! Bảng `customers_order_facts`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Khoá chính (`tenant_id`, `order_id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_order_facts", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub order_id: Uuid,
    pub profile_id: Uuid,
    pub org_id: Uuid,
    pub number: String,
    pub channel: String,
    pub status: String,
    pub currency: String,
    pub net_minor: i64,
    pub refunded_minor: i64,
    pub placed_at: Timestamp,
    pub completed_at: Option<Timestamp>,
    pub updated_at: Timestamp,
}
