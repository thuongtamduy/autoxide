//! Bảng `content_menus`: menu theo (`key`, `locale`).

use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Dòng của `content_menus` (lớp `db` của kernel, D-20261126-kernel-data-layer).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_menus", scope = tenant)]
pub(crate) struct MenuRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub key: String,
    pub locale: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
