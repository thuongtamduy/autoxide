//! Bảng `support_policies`: chính sách hỗ trợ riêng của một nút (JSON của `Policy`).
//!
//! Khoá chính ghép (`tenant_id`, `org_id`): không cột nào mang `#[record(primary_key)]`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "support_policies", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub body: String,
    pub updated_at: Timestamp,
}
