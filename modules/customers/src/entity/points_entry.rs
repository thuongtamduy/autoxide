//! Bảng `customers_points_entries`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_points_entries", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub profile_id: Uuid,
    pub lot_id: Option<Uuid>,
    pub lot_key: String,
    pub kind: String,
    pub points: i64,
    pub value_minor: i64,
    pub currency: String,
    pub reference: String,
    pub reason: Option<String>,
    pub actor_id: Option<Uuid>,
    pub created_at: Timestamp,
}
