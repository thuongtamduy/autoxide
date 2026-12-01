//! Bảng `support_reply_drafts`: bản nháp trả lời của một phiếu.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "support_reply_drafts", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub ticket_id: Uuid,
    pub body: String,
    pub ai_assisted: bool,
    pub created_at: Timestamp,
    pub used_at: Option<Timestamp>,
}
