//! Bảng `orders_reviews`: đánh giá của người đã nhận hàng, một đánh giá mỗi dòng đơn.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_reviews", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub order_id: Uuid,
    pub order_line_id: Uuid,
    pub product_id: Uuid,
    pub variant_id: Uuid,
    pub author_user_id: Uuid,
    pub rating: i32,
    pub body: String,
    pub media_ids: String,
    pub has_media: bool,
    pub status: String,
    pub hidden_reason: Option<String>,
    pub hidden_by: Option<Uuid>,
    pub hidden_at: Option<Timestamp>,
    pub reply: Option<String>,
    pub replied_by: Option<Uuid>,
    pub replied_at: Option<Timestamp>,
    pub helpful_count: i32,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
