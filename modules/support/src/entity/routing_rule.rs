//! Bảng `support_routing_rules`: quy tắc tự phân công phiếu mới vào nhóm.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "support_routing_rules", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub category: Option<String>,
    pub channel: Option<String>,
    pub team_id: Uuid,
    pub position: i32,
    pub created_at: Timestamp,
}
