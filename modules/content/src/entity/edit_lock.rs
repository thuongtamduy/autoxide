//! Bảng `content_edit_locks`: ai đang sửa một mục, tới khi nào (bước 67).

use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Dòng của `content_edit_locks` (lớp `db` của kernel, D-20261126-kernel-data-layer).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_edit_locks", scope = tenant)]
pub(crate) struct EditLockRow {
    /// Khách sở hữu dòng (bước 33), cột đầu của khoá chính.
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub entry_id: Uuid,
    pub user_id: Uuid,
    pub api_key_id: Option<Uuid>,
    pub acquired_at: Timestamp,
    pub expires_at: Timestamp,
}
