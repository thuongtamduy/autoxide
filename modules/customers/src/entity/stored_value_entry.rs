//! Bảng `customers_stored_value_entries`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_stored_value_entries", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub instrument: String,
    pub instrument_id: Uuid,
    pub kind: String,
    pub amount_minor: i64,
    pub currency: String,
    pub reference: String,
    pub reason: Option<String>,
    pub actor_id: Option<Uuid>,
    pub created_at: Timestamp,
}
