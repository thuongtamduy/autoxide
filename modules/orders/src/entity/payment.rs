//! Bảng `orders_payments`: một khoản thanh toán của đơn.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_payments", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub order_id: Uuid,
    pub purpose: String,
    pub method: String,
    pub gateway: Option<String>,
    pub ledger_payment_id: Option<Uuid>,
    pub external_id: Option<String>,
    pub reference: String,
    pub amount_minor: i64,
    pub currency: String,
    pub tendered_minor: Option<i64>,
    pub status: String,
    pub action: Option<String>,
    pub expires_at: Option<Timestamp>,
    pub succeeded_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub installment: Option<String>,
}
