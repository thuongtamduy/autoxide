//! Bảng `customers_point_holds`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Khoá chính (`tenant_id`, `reference`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_point_holds", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub reference: String,
    pub profile_id: Uuid,
    pub points: i64,
    pub amount_minor: i64,
    pub currency: String,
    pub lots: String,
    pub status: String,
    pub expires_at: Timestamp,
    pub created_at: Timestamp,
}
