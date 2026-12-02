//! Bảng `orders_advance_plans`: kế hoạch trả trước một phần của một đơn có hàng đặt trước.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_advance_plans", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub order_id: Uuid,
    pub currency: String,
    pub advance_minor: i64,
    pub upfront_minor: i64,
    pub balance_minor: i64,
    pub balance_method: String,
    pub terms: String,
    pub terms_sha256: String,
    pub status: String,
    pub balance_attempt: i32,
    pub balance_requested_at: Option<Timestamp>,
    pub balance_due_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
