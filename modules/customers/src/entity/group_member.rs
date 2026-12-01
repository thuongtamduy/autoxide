//! Bảng `customers_group_members`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Khoá chính (`tenant_id`, `group_id`, `profile_id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_group_members", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub group_id: Uuid,
    pub profile_id: Uuid,
    pub source: String,
    pub added_at: Timestamp,
}
