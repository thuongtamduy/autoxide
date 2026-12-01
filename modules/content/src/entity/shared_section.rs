//! Bảng `content_shared_sections`: khu dùng chung nhiều trang (bước 67).

use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Dòng của `content_shared_sections` (lớp `db` của kernel, D-20261126-kernel-data-layer).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_shared_sections", scope = tenant)]
pub(crate) struct SharedSectionRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    /// Nút sở hữu khu (gốc = cả khách); quyền theo nút như bài viết.
    pub org_id: Uuid,
    pub name: String,
    /// Bố cục khối JSON.
    pub layout: String,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
