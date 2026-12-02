//! Bảng `orders_carts`: một giỏ hàng (người mua đăng nhập hay vãng lai).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_carts", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub buyer_user_id: Option<Uuid>,
    pub token_hash: Option<String>,
    pub currency: String,
    pub locale: String,
    pub codes: String,
    pub voucher_ids: String,
    pub gift_selections: String,
    pub ship_to: Option<String>,
    pub shipping_option: Option<String>,
    pub payment_method: Option<String>,
    pub attribution: Option<String>,
    pub status: String,
    pub merged_into: Option<Uuid>,
    pub active_buyer_key: Option<String>,
    pub abandoned_notified_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub expires_at: Timestamp,
}
