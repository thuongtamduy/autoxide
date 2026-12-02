//! Bảng `conversations_voice_events`: webhook của nhà cung cấp thoại, nguyên văn đã kiểm chữ ký.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "conversations_voice_events", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub provider: String,
    pub provider_event_id: String,
    pub call_id: Option<Uuid>,
    pub notification: String,
    pub body: String,
    pub status: String,
    pub received_at: Timestamp,
}
