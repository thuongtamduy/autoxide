//! Bảng `content_terms`: danh mục (cây) và thẻ (phẳng).

use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Dòng của `content_terms` (lớp `db` của kernel, D-20261126-kernel-data-layer).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_terms", scope = tenant)]
pub(crate) struct TermRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    /// `category` hoặc `tag`.
    pub taxonomy: String,
    pub parent_id: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
