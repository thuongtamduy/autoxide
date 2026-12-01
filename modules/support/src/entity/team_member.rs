//! Bảng `support_team_members`: thành viên nhóm, cờ "nhận việc", lần được giao cuối (chia vòng).
//!
//! Khoá chính ghép (`tenant_id`, `team_id`, `user_id`): không cột nào mang `#[record(primary_key)]`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "support_team_members", scope = tenant)]
pub struct Model {
    pub tenant_id: TenantKey,
    pub team_id: Uuid,
    pub user_id: Uuid,
    pub accepting: bool,
    pub last_assigned_at: Option<Timestamp>,
    pub created_at: Timestamp,
}
