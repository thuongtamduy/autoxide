//! Bảng `support_messages`: tin nhắn của phiếu — chỉ thêm, không sửa (ẩn kèm lý do).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "support_messages", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub ticket_id: Uuid,
    pub kind: String,
    pub author_kind: String,
    pub author_user_id: Option<Uuid>,
    pub body: String,
    pub media_ids: String,
    pub mentions: String,
    pub hidden_at: Option<Timestamp>,
    pub hidden_by: Option<Uuid>,
    pub hidden_reason: Option<String>,
    pub ai_assisted: bool,
    pub auto_reply: bool,
    pub created_at: Timestamp,
}
