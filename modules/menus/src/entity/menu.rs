//! Bảng `menus_menus`: một menu theo (`key`, `locale`).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Một menu.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "menus_menus", scope = tenant)]
pub(crate) struct Menu {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: TenantKey,
    /// Website (nút của cây tổ chức) của menu (bước 34); gốc = ID của khách. Luôn có giá trị.
    pub org_id: Option<Uuid>,
    pub key: String,
    pub locale: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Người tạo hay thay cây mục gần nhất; `None`: không biết (menu trước bản này, hay lệnh
    /// chạy bằng hệ thống).
    pub updated_by: Option<Uuid>,
}
