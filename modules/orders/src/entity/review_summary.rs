//! Bảng `orders_review_summaries`: bản nháp tóm tắt đánh giá bằng AI chờ nhân viên duyệt.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_review_summaries", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub product_id: Uuid,
    pub locale: String,
    pub approved_key: Option<String>,
    pub body: Option<String>,
    pub themes: String,
    pub status: String,
    pub source_review_count: i32,
    pub model: Option<String>,
    pub requested_by: Uuid,
    pub generated_at: Option<Timestamp>,
    pub reviewed_by: Option<Uuid>,
    pub reviewed_at: Option<Timestamp>,
    pub created_at: Timestamp,
}
