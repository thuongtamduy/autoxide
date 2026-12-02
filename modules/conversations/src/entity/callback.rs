//! Bảng `conversations_callback_requests`: người mua xin cửa hàng gọi lại.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "conversations_callback_requests", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub thread_id: Uuid,
    pub requester_user_id: Option<Uuid>,
    pub client_id: String,
    pub phone_sealed: Option<String>,
    pub phone_masked: String,
    pub phone_source: String,
    pub window_start: Timestamp,
    pub window_end: Timestamp,
    pub recording_ack_at: Option<Timestamp>,
    pub status: String,
    pub open_key: Option<String>,
    pub assigned_user_id: Option<Uuid>,
    pub attempts: i32,
    pub last_call_id: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
