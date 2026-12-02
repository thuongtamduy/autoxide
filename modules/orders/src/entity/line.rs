//! Bảng `orders_lines`: một dòng của đơn (bản chụp lúc đặt).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Date;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_lines", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub order_id: Uuid,
    pub line_key: String,
    pub parent_line_id: Option<Uuid>,
    pub variant_id: Uuid,
    pub product_id: Uuid,
    pub category_id: Option<Uuid>,
    pub seller_org_id: Uuid,
    pub kind: String,
    pub sku: String,
    pub name: String,
    pub snapshot: String,
    pub sale_mode: String,
    pub preorder_available_on: Option<Date>,
    pub requires_shipping: bool,
    pub tax_inclusive: bool,
    pub quantity: i64,
    pub unit_price_minor: i64,
    pub subtotal_minor: i64,
    pub discount_minor: i64,
    pub net_minor: i64,
    pub tax_minor: i64,
    pub total_minor: i64,
    pub compare_at_minor: Option<i64>,
    pub discounts: String,
    pub gift_of: Option<Uuid>,
    pub warehouse_org_id: Option<Uuid>,
    pub returned_quantity: i64,
    pub allocated_quantity: i64,
    pub cancelled_quantity: i64,
    pub preorder_delayed_to: Option<Date>,
    pub advance_minor: Option<i64>,
    pub preorder_commit_at: Option<Timestamp>,
    pub created_at: Timestamp,
}
