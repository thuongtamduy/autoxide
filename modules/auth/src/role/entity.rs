//! Ba bảng role trên lớp `db` của kernel.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Một role của khách.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_role", scope = tenant)]
pub(crate) struct RoleRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng.
    pub tenant_id: TenantKey,
    pub name: String,
    pub description: String,
    pub all_permissions: bool,
    /// Quyền của role chỉ có hiệu lực khi tài khoản đã bật MFA (TOTP hay passkey).
    pub requires_mfa: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Một permission (cho phép hay cấm, phạm vi) của một role.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_role_permission", scope = tenant)]
pub(crate) struct RolePermissionRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng.
    pub tenant_id: TenantKey,
    pub role_id: Uuid,
    pub permission: String,
    /// Độ sâu: `own`, `unit`, `subtree`, `tenant`.
    pub scope: String,
    /// `allow` (cấp) hay `deny` (cấm: thắng mọi `allow`; độ sâu luôn `tenant`).
    pub effect: String,
}

/// Một người giữ một role, ở một nút (`org_id`; `None`: nút gốc).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_user_role", scope = tenant)]
pub(crate) struct UserRoleRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng.
    pub tenant_id: TenantKey,
    pub user_id: Uuid,
    pub role_id: Uuid,
    /// Nút của membership. `None` (NULL) nghĩa là nút gốc, như ID của khách: code hiện tại ghi ID của khách, nhưng cột
    /// cho phép NULL, nên truy vấn "ở gốc" luôn nhận cả hai (`holders.rs`, `role::service::holders`).
    pub org_id: Option<Uuid>,
    pub created_at: Timestamp,
    /// Điều kiện theo ngữ cảnh: JSON của `role::conditions::Conditions`; `None`: luôn hiệu lực.
    pub conditions: Option<String>,
    /// Đủ điều kiện: role chỉ có hiệu lực trong một lần kích hoạt còn hạn.
    pub eligible: bool,
}
