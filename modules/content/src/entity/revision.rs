//! Bảng `content_revisions`: ảnh chụp đầy đủ các trường sửa được của một mục.

use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Dòng của `content_revisions` (lớp `db` của kernel, D-20261126-kernel-data-layer).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_revisions", scope = tenant)]
pub(crate) struct RevisionRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub entry_id: Uuid,
    /// JSON của `Snapshot` (xem `revisions.rs`).
    pub snapshot: String,
    /// `initial`, `explicit_save`, `background_save`, `published`, `unpublished`, `restored`,
    /// `scheduled`.
    pub reason: String,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
}
