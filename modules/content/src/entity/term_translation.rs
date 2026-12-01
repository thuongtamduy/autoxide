//! Bảng `content_term_translations`: tên, slug, mô tả của term theo ngôn ngữ.

use uuid::Uuid;

/// Dòng của `content_term_translations` (lớp `db` của kernel, D-20261126-kernel-data-layer).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_term_translations", scope = tenant)]
pub(crate) struct TermTranslationRow {
    /// Khách sở hữu dòng (bước 33), cột đầu của khoá chính.
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub term_id: Uuid,
    pub locale: String,
    pub taxonomy: String,
    pub name: String,
    pub slug: String,
    pub description: String,
    pub meta_title: String,
    pub meta_description: String,
}
