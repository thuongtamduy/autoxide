//! Bảng `orders_review_stats`: thống kê sao của đánh giá đang công khai theo sản phẩm.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_review_stats", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub product_id: Uuid,
    pub review_count: i64,
    pub rating_sum: i64,
    pub count_1: i64,
    pub count_2: i64,
    pub count_3: i64,
    pub count_4: i64,
    pub count_5: i64,
    pub media_count: i64,
    pub updated_at: Timestamp,
}
