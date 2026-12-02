//! Bảng `bookings_services`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "bookings_services", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub name: String,
    /// Tên theo ngôn ngữ khác, JSON `{"en": "…"}`.
    pub names: String,
    pub description: String,
    pub duration_minutes: i32,
    pub buffer_before_minutes: i32,
    pub buffer_after_minutes: i32,
    pub price_minor: i64,
    pub currency: String,
    pub deposit_kind: String,
    pub deposit_value: i64,
    pub capacity: i32,
    pub active: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
