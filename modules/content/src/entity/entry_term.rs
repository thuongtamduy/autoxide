//! Bảng `content_entry_terms`: mục mang term nào (term đầu là chính).

use uuid::Uuid;

/// Dòng của `content_entry_terms` (lớp `db` của kernel, D-20261126-kernel-data-layer).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_entry_terms", scope = tenant)]
pub(crate) struct EntryTermRow {
    /// Khách sở hữu dòng (bước 33), cột đầu của khoá chính.
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub entry_id: Uuid,
    pub term_id: Uuid,
    pub sort_order: i32,
}
