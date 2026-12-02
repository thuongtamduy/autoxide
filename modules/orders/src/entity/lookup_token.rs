//! Bảng `orders_lookup_tokens`: token xem đơn vãng lai (chỉ lưu bản băm), mở đúng một đơn.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_lookup_tokens", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub order_id: Uuid,
    pub phone_hash: String,
    pub token_hash: String,
    pub expires_at: Timestamp,
    pub otp_confirmed_at: Timestamp,
    pub created_at: Timestamp,
}
