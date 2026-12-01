//! Bảng `content_types`: loại nội dung tự định nghĩa của khách (bước 67, D-235).

use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Dòng của `content_types` (lớp `db` của kernel, D-20261126-kernel-data-layer).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_types", scope = tenant)]
pub(crate) struct ContentTypeRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    /// Website của loại (nút; gốc = cả khách).
    pub org_id: Uuid,
    /// `snake_case`, không đổi khi loại đã có mục.
    pub key: String,
    /// JSON: `{"one": {lang: nhãn}, "many": {lang: nhãn}}`.
    pub labels: String,
    pub icon: String,
    pub routable: bool,
    pub path_prefix: Option<String>,
    pub body: String,
    pub has_seo: bool,
    pub listable: bool,
    pub active: bool,
    /// Bố cục mẫu của trang chi tiết (JSON trong `text`), chỉ loại có trang; `NULL`: không có.
    pub detail_layout: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
