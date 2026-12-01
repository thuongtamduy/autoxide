//! Bảng `support_macros`: câu trả lời mẫu của một nút.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "support_macros", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub name: String,
    pub bodies: String,
    pub auto_reply: bool,
    pub questions: String,
    pub approved_by: Option<Uuid>,
    pub approved_at: Option<Timestamp>,
    pub review_due_on: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
