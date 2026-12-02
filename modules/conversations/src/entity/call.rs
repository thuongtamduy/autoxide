//! Bảng `conversations_calls`: một cuộc gọi (người mua gọi tới hay cửa hàng gọi ra).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "conversations_calls", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub thread_id: Uuid,
    pub callback_id: Option<Uuid>,
    pub direction: String,
    pub status: String,
    pub provider: String,
    pub provider_call_id: Option<String>,
    pub agent_user_id: Option<Uuid>,
    pub caller_user_id: Option<Uuid>,
    pub started_at: Option<Timestamp>,
    pub answered_at: Option<Timestamp>,
    pub ended_at: Option<Timestamp>,
    pub duration_seconds: Option<i32>,
    pub recording_enabled: bool,
    pub recording_ack_at: Option<Timestamp>,
    pub provider_recording_id: Option<String>,
    pub recording_ref: Option<String>,
    pub recording_expires_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
