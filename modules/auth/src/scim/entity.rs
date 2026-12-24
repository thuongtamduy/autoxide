//! Bảng SCIM trên lớp `db` của kernel. Khoá chính (`tenant_id`, `id`).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Token SCIM của khách (chỉ bản băm).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_scim_tokens", scope = tenant)]
pub(crate) struct ScimTokenRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub name: String,
    pub prefix: String,
    pub token_hash: String,
    pub created_by: Uuid,
    pub created_at: Timestamp,
    pub last_used_at: Option<Timestamp>,
    /// Hết hạn lúc này. Mọi token đều có (migration `m0013` điền cho token cũ); `None` coi như đã hết hạn.
    pub expires_at: Option<Timestamp>,
    /// Dải IP được gọi, CIDR cách nhau bằng dấu phẩy (như `allowed_ips` của API key); `None`: mọi địa chỉ.
    pub allowed_ips: Option<String>,
    /// Lúc đã ghi event "sắp hết hạn" (`expiry_notice.rs`); `None`: chưa.
    pub expiry_noticed_at: Option<Timestamp>,
}

/// Người dùng do SCIM tạo / nhận diện.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_scim_users", scope = tenant)]
pub(crate) struct ScimUserRow {
    pub tenant_id: TenantKey,
    /// ID tài khoản (`auth_user.id`).
    pub id: Uuid,
    pub user_name: String,
    pub user_name_key: String,
    pub external_id: Option<String>,
    pub external_key: Option<String>,
    pub given_name: Option<String>,
    pub family_name: Option<String>,
    /// Người tạo token SCIM đã tạo hay nhận về liên kết này (NULL: dòng trước m0049, không biết).
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Nhóm SCIM của nhà cung cấp danh tính.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_scim_groups", scope = tenant)]
pub(crate) struct ScimGroupRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub display_name: String,
    pub display_name_key: String,
    pub external_id: Option<String>,
    pub external_key: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Một người trong một nhóm SCIM.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_scim_group_members", scope = tenant)]
pub(crate) struct ScimMemberRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub group_id: Uuid,
    pub user_id: Uuid,
    /// Người tạo token SCIM đã đưa người này vào nhóm, hay người đã duyệt (NULL: dòng trước m0049).
    pub added_by: Option<Uuid>,
    pub created_at: Timestamp,
}

/// Luật: thành viên nhóm SCIM giữ role ở nút.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_scim_group_mappings", scope = tenant)]
pub(crate) struct ScimMappingRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub group_id: Uuid,
    pub org_id: Uuid,
    pub role_id: Uuid,
    pub created_by: Uuid,
    pub created_at: Timestamp,
}

/// Một quyền do luật ánh xạ SCIM trao (gắn với dòng `auth_user_role`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_scim_grants", scope = tenant)]
pub(crate) struct ScimGrantRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub user_role_id: Uuid,
    pub user_id: Uuid,
    pub org_id: Uuid,
    pub role_id: Uuid,
    pub created_at: Timestamp,
}
