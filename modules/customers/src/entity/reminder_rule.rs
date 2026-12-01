//! Bảng `customers_reminder_rules`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_reminder_rules", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub delays_minutes: String,
    pub enabled: bool,
    pub effective_from: Timestamp,
    pub created_at: Timestamp,
}
