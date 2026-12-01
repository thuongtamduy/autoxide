//! Bảng `content_entry_authors`: tác giả của mục (người đầu là chính).

use uuid::Uuid;

/// Dòng của `content_entry_authors` (lớp `db` của kernel, D-20261126-kernel-data-layer).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_entry_authors", scope = tenant)]
pub(crate) struct EntryAuthorRow {
    /// Khách sở hữu dòng (bước 33), cột đầu của khoá chính.
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub entry_id: Uuid,
    pub author_id: Uuid,
    pub sort_order: i32,
}
