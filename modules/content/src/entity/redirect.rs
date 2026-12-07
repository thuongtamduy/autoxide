//! Bảng `content_redirects`: chuyển hướng từ một đường dẫn cũ.

use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Dòng của `content_redirects` (lớp `db` của kernel).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_redirects", scope = tenant)]
pub(crate) struct RedirectRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    /// Nút (website) sở hữu chuyển hướng: áp cho website của nút đó và của nút cấp dưới.
    pub org_id: Option<Uuid>,
    pub locale: String,
    pub from_path: String,
    /// Đích là một mục (theo ID: không thành chuỗi chuyển hướng)…
    pub to_entry_id: Option<Uuid>,
    /// …hoặc một địa chỉ.
    pub to_url: Option<String>,
    /// 301, 302, 307, 308, hoặc 410 (đã gỡ).
    pub status_code: i32,
    /// `auto`, `manual` hoặc `gone`.
    pub source: String,
    /// Khoá tìm (`search::fold` của đường dẫn cũ và địa chỉ đích): `q` của danh sách.
    pub search_key: String,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
