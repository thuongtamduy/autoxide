//! Bảng `customers_wishlist_items`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Khoá chính (`tenant_id`, `profile_id`, `product_id`, `variant_key`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_wishlist_items", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub profile_id: Uuid,
    pub product_id: Uuid,
    pub variant_key: String,
    /// UUIDv7 cấp khi thêm (dòng cũ: cấp ở migration `m0013`), cho cursor của danh sách; unique trong
    /// khách (`customers_wishlist_items_id_key`). `Option` vì trên SQLite cột để nullable (m0013); ứng dụng luôn ghi.
    pub id: Option<Uuid>,
    pub variant_id: Option<Uuid>,
    pub added_at: Timestamp,
    pub baseline_price_minor: Option<i64>,
    pub baseline_currency: Option<String>,
    pub baseline_at: Option<Timestamp>,
    pub back_in_stock_alerted_at: Option<Timestamp>,
    pub price_drop_alerted_at: Option<Timestamp>,
}
