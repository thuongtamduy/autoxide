//! Bảng `conversations_voice_lines`: đường dây thoại của một nút.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "conversations_voice_lines", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub provider: String,
    pub hotline: String,
    pub line_token_hash: String,
    pub recording_enabled: bool,
    pub callback_hours: String,
    pub utc_offset_minutes: i32,
    pub active: bool,
    pub updated_at: Timestamp,
}
