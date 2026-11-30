//! Bảng `customers_stored_value_holds`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Khoá chính (`tenant_id`, `reference`, `instrument`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_stored_value_holds", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub reference: String,
    pub instrument: String,
    pub instrument_id: Uuid,
    pub amount_minor: i64,
    pub currency: String,
    pub status: String,
    pub expires_at: Timestamp,
    pub created_at: Timestamp,
}
