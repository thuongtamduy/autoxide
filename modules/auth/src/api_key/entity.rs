//! Bảng của API key trên lớp `db` của kernel. Chỉ dùng trong module này.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Một dòng của `auth_api_key`.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_api_key", scope = tenant)]
pub(crate) struct KeyRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub user_id: Uuid,
    pub name: String,
    pub prefix: String,
    pub key_hash: String,
    pub expires_at: Option<Timestamp>,
    /// Dải IP được gọi, CIDR cách nhau bằng dấu phẩy; NULL: mọi địa chỉ.
    pub allowed_ips: Option<String>,
    /// Key này thay key nào khi xoay vòng; NULL: tạo mới.
    pub rotated_from: Option<Uuid>,
    /// Nút của hàng rào; nút gốc = không rào. Luôn có giá trị.
    pub org_id: Option<Uuid>,
    pub last_used_at: Option<Timestamp>,
    pub created_at: Timestamp,
    /// `human`, `agent` hay `service`.
    pub kind: String,
    /// `active` hay `pending` (chờ quản trị duyệt).
    pub status: String,
    /// Người duyệt và lúc duyệt; NULL khi key không cần duyệt.
    pub approved_by: Option<Uuid>,
    pub approved_at: Option<Timestamp>,
    /// Key chỉ với tới bản ghi đã chọn: bản ghi nằm trong `kernel_shares` (`subject_kind = api_key`).
    pub records_only: bool,
    /// Lúc đã ghi event "sắp hết hạn" (`expiry_notice.rs`); `None`: chưa.
    pub expiry_noticed_at: Option<Timestamp>,
}

/// Một permission đã trao cho một key (`auth_api_key_permission`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_api_key_permission", scope = tenant)]
pub(crate) struct KeyPermissionRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub api_key_id: Uuid,
    pub permission: String,
}
