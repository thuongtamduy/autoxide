//! Bảng `conversations_messages`: tin nhắn, chỉ thêm (không sửa; thu hồi thì ẩn nội dung, giữ dấu).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "conversations_messages", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub thread_id: Uuid,
    pub author_kind: String,
    pub author_user_id: Option<Uuid>,
    pub body: String,
    pub media_ids: String,
    pub client_id: String,
    pub call_id: Option<Uuid>,
    pub auto_reply: bool,
    pub recalled_at: Option<Timestamp>,
    pub created_at: Timestamp,
}
