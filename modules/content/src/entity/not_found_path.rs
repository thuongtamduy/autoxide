//! Bảng `content_not_found_paths`: số lượt hỏi đường dẫn không có, theo website và ngày (bước 67).

use uuid::Uuid;

/// Dòng của `content_not_found_paths` (lớp `db` của kernel, D-20261126-kernel-data-layer).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_not_found_paths", scope = tenant)]
pub(crate) struct NotFoundPathRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub org_id: Uuid,
    pub path_hash: String,
    pub locale: String,
    pub path: String,
    /// `YYYY-MM-DD` (UTC).
    pub day: String,
    pub hits: i64,
}
