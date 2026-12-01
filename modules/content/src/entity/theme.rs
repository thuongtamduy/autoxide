//! Bảng `content_themes`: phần ghi đè token giao diện của một nút (bước 67).

use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Dòng của `content_themes` (lớp `db` của kernel, D-20261126-kernel-data-layer).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_themes", scope = tenant)]
pub(crate) struct ThemeRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    /// Nút của cây tổ chức (gốc = cả khách).
    pub org_id: Uuid,
    /// Object JSON tên token → giá trị (chỉ phần ghi đè).
    pub tokens: String,
    pub updated_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
