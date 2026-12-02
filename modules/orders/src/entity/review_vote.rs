//! Bảng `orders_review_votes`: phiếu "hữu ích", mỗi người một phiếu mỗi đánh giá.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_review_votes", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub review_id: Uuid,
    pub user_id: Uuid,
    pub created_at: Timestamp,
}
