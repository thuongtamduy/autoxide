//! Bảng `orders_invoice_links`: hoá đơn điện tử (chứng từ của `invoices`) gắn với đơn.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_invoice_links", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub order_id: Uuid,
    pub return_id: Option<Uuid>,
    pub kind: String,
    pub document_id: Uuid,
    pub status: String,
    pub reference: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
