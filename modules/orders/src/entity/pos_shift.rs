//! Bảng `orders_pos_shifts`: ca bán hàng của một quầy (tiền đầu ca, tiền đếm được, chênh lệch).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_pos_shifts", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub register_code: String,
    pub open_key: Option<String>,
    pub opened_by: Uuid,
    pub opened_at: Timestamp,
    pub currency: String,
    pub opening_cash_minor: i64,
    pub closed_by: Option<Uuid>,
    pub closed_at: Option<Timestamp>,
    pub expected_cash_minor: Option<i64>,
    pub counted_cash_minor: Option<i64>,
    pub variance_minor: Option<i64>,
    pub variance_reason: Option<String>,
    pub variance_note: Option<String>,
    pub approved_by: Option<Uuid>,
    pub approved_at: Option<Timestamp>,
    pub status: String,
    pub updated_at: Timestamp,
}
