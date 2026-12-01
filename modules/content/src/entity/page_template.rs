//! Bảng `content_page_templates`: trang mẫu của khách (bước 67).

use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Dòng của `content_page_templates` (lớp `db` của kernel, D-20261126-kernel-data-layer).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_page_templates", scope = tenant)]
pub(crate) struct PageTemplateRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub org_id: Uuid,
    pub industry: String,
    pub locale: String,
    pub name: String,
    pub description: String,
    /// Bố cục khối JSON.
    pub layout: String,
    pub preset_key: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
}
