//! Bảng `orders_refunds`: một lượt hoàn tiền của đơn.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_refunds", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub order_id: Uuid,
    pub return_id: Option<Uuid>,
    pub payment_id: Uuid,
    pub reference: String,
    pub reference_fingerprint: String,
    pub amount_minor: i64,
    pub currency: String,
    pub status: String,
    pub ledger_refund_id: Option<Uuid>,
    pub reason: String,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Đang có lời gọi / job gửi lượt hoàn này tới `ledger` tới mốc này (trống: không ai gửi): không ai khác gửi chen.
    pub send_lease_until: Option<Timestamp>,
}
