//! Ba bảng role trên lớp `db` của kernel (D-20261126-kernel-data-layer).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Một role của khách.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_role", scope = tenant)]
pub(crate) struct RoleRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: TenantKey,
    pub name: String,
    pub description: String,
    pub all_permissions: bool,
    /// Quyền của role chỉ có hiệu lực khi tài khoản đã bật MFA (TOTP hay passkey, D-308).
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
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: TenantKey,
    pub role_id: Uuid,
    pub permission: String,
    /// Độ sâu: `own`, `unit`, `subtree`, `tenant` (bước 34).
    pub scope: String,
    /// `allow` (cấp) hay `deny` (cấm, bước 54: thắng mọi `allow`; độ sâu luôn `tenant`).
    pub effect: String,
}

/// Một người giữ một role, ở một nút (`org_id`; `None`: nút gốc).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_user_role", scope = tenant)]
pub(crate) struct UserRoleRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: TenantKey,
    pub user_id: Uuid,
    pub role_id: Uuid,
    /// Nút của membership (bước 34); nút gốc = ID của khách. Luôn có giá trị.
    pub org_id: Option<Uuid>,
    pub created_at: Timestamp,
}
