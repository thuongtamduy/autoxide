//! Bảng `content_ai_turns`: lịch sử trò chuyện AI của trang (bước 67).

use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_ai_turns", scope = tenant)]
pub(crate) struct AiTurnRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub entry_id: Uuid,
    pub kind: String,
    pub instruction: String,
    pub selection: Option<String>,
    pub status: String,
    pub tries: i32,
    pub error_code: Option<String>,
    pub error_detail: Option<String>,
    pub base_version: Timestamp,
    pub previous_revision_id: Option<Uuid>,
    pub revision_id: Option<Uuid>,
    /// JSON của `PrincipalSnapshot`.
    pub principal: String,
    pub requested_by: Uuid,
    pub created_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}
