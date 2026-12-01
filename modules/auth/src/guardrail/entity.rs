//! Bảng rào quyền `auth_tenant_guardrails` trên lớp `db` của kernel.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Rào quyền tối đa khách cha đặt cho một khách con.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_tenant_guardrails", scope = tenant)]
pub(crate) struct GuardrailRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách bị rào (rào áp cho nó và mọi khách cấp dưới của nó).
    pub tenant_id: TenantKey,
    /// Khách cấp trên đã đặt rào.
    pub set_by_tenant_id: Uuid,
    /// Permission tối đa, tên cách nhau bằng dấu cách, theo thứ tự tên.
    pub max_permissions: String,
    pub updated_by: Uuid,
    pub updated_at: Timestamp,
}
