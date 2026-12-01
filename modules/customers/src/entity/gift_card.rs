//! Bảng `customers_gift_cards`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_gift_cards", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_scope: Option<Uuid>,
    pub code_hash: String,
    pub code_last4: String,
    pub initial_minor: i64,
    pub balance_minor: i64,
    pub currency: String,
    pub status: String,
    pub expires_at: Option<Timestamp>,
    pub owner_profile_id: Option<Uuid>,
    pub issued_reference: String,
    pub issued_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
