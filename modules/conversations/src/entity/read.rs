//! Bảng `conversations_reads`: con trỏ "đã đọc tới đâu" của từng người trong một cuộc trò chuyện.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "conversations_reads", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub thread_id: Uuid,
    pub user_id: Uuid,
    pub last_read_message_id: Uuid,
    pub read_at: Timestamp,
}
