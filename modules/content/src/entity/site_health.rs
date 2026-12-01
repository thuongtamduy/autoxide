//! Bảng `content_site_health`: lần kiểm sức khoẻ gần nhất của một website (bước 67).

use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Dòng của `content_site_health` (lớp `db` của kernel, D-20261126-kernel-data-layer).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_site_health", scope = tenant)]
pub(crate) struct SiteHealthRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    /// Website (nút của cây tổ chức).
    pub org_id: Uuid,
    /// JSON: danh sách phát hiện.
    pub findings: String,
    pub findings_count: i32,
    pub checked_by: Option<Uuid>,
    pub checked_at: Timestamp,
}
