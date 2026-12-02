//! Bảng `conversations_reports`: báo vi phạm về một cuộc trò chuyện hay một tin.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "conversations_reports", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub thread_id: Uuid,
    pub message_id: Option<Uuid>,
    pub reporter_kind: String,
    pub reporter_user_id: Option<Uuid>,
    pub reason: String,
    pub status: String,
    pub resolved_by: Option<Uuid>,
    pub resolved_at: Option<Timestamp>,
    pub created_at: Timestamp,
}
