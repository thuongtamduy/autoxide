//! Bảng của module `organizations` (lớp `db` của kernel). Chỉ dùng trong module
//! này. Cấu trúc cây (cha, độ sâu, tổ tiên) nằm ở kernel (`OrgTree`); bảng ở đây giữ phần nghĩa của nút.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Một nút của cây tổ chức.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "organizations_unit", scope = tenant)]
pub(crate) struct Unit {
    /// = ID của nút trong `kernel_org_units`; nút gốc có ID = ID của khách.
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Bản sao cha của nút (cho lọc danh sách); nguồn đúng là cây của kernel.
    pub parent_id: Option<Uuid>,
    pub unit_type: String,
    pub name: String,
    /// `search::word_key` của tên và mã: tìm toàn văn (theo từ, không dấu), có chỉ mục "chứa" của kernel.
    pub search_text: String,
    /// Mã nội bộ (vd mã cửa hàng), duy nhất trong khách khi có.
    pub code: Option<String>,
    /// `pending` / `active` / `suspended` / `archived`.
    pub status: String,
    pub status_reason: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Loại nút của khách; khoá chính (`tenant_id`, `code`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "organizations_unit_type", scope = tenant)]
pub(crate) struct UnitType {
    pub tenant_id: TenantKey,
    pub code: String,
    pub name: String,
    pub description: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Giá trị một cài đặt kế thừa ở một nút; khoá chính (`tenant_id`, `org_id`, `key`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "organizations_setting", scope = tenant)]
pub(crate) struct Setting {
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub key: String,
    /// JSON đã kiểm.
    pub value: String,
    pub updated_by: Option<Uuid>,
    pub updated_at: Timestamp,
}

/// Hồ sơ công khai của nút; khoá chính (`tenant_id`, `org_id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "organizations_profile", scope = tenant)]
pub(crate) struct ProfileRow {
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub public: bool,
    pub position: i32,
    pub display_name: Option<String>,
    pub address_country: Option<String>,
    pub address_province_code: Option<String>,
    pub address_province_name: Option<String>,
    pub address_commune_code: Option<String>,
    pub address_commune_name: Option<String>,
    pub address_line: Option<String>,
    /// JSON: `[OpeningHours]`.
    pub opening_hours: String,
    /// JSON: `[SpecialDay]`.
    pub special_days: String,
    pub pickup: bool,
    pub cover_media_id: Option<Uuid>,
    pub updated_by: Option<Uuid>,
    pub updated_at: Timestamp,
}

/// Nhóm nút ngoài cây; khoá chính (`tenant_id`, `id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "organizations_group", scope = tenant)]
pub(crate) struct Group {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub name: String,
    /// `search::fold(name)`: tên duy nhất trong khách, không phân biệt dấu và hoa thường.
    pub name_folded: String,
    /// `search::word_key(name)`: tìm toàn văn (theo từ, không dấu), có chỉ mục "chứa" của kernel.
    pub search_text: String,
    pub description: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Một nút trong một nhóm; khoá chính (`tenant_id`, `group_id`, `org_id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "organizations_group_member", scope = tenant)]
pub(crate) struct GroupMember {
    pub tenant_id: TenantKey,
    pub group_id: Uuid,
    /// Nút bất kỳ của khách; không foreign key (nút lưu trữ vẫn ở lại trong nhóm).
    pub org_id: Uuid,
    pub added_by: Option<Uuid>,
    pub added_at: Timestamp,
}
