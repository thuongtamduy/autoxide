//! Bảng `support_links`: phiếu gắn với bản ghi khác (`<kind>:<id>`, sổ đối tượng D-123).
//!
//! Khoá chính ghép (`tenant_id`, `ticket_id`, `target`): không cột nào mang `#[record(primary_key)]`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "support_links", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub ticket_id: Uuid,
    pub target: String,
    pub created_at: Timestamp,
}
