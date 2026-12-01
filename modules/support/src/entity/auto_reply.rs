//! Bảng `support_auto_replies`: nhật ký trả lời tự động.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "support_auto_replies", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub thread: String,
    pub message_ref: String,
    pub source_kind: String,
    pub macro_id: Option<Uuid>,
    pub intent: Option<String>,
    pub confidence_bp: i32,
    pub feedback: Option<String>,
    pub reply_message_id: Option<Uuid>,
    pub created_at: Timestamp,
}
