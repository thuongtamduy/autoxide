//! Bảng `customers_refund_facts`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Khoá chính (`tenant_id`, `refund_id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_refund_facts", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub refund_id: Uuid,
    pub order_id: Uuid,
    pub amount_minor: i64,
    pub created_at: Timestamp,
}
