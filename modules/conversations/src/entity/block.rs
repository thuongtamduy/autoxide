//! Bảng `conversations_blocks`: người dùng bị một nút chặn nhắn tin.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "conversations_blocks", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub user_id: Uuid,
    pub reason: String,
    pub blocked_by: Option<Uuid>,
    pub created_at: Timestamp,
}
