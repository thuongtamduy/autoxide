//! Bảng `content_site_regions`: đầu trang / chân trang của website (bước 67, D-234).

use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Dòng của `content_site_regions` (lớp `db` của kernel, D-20261126-kernel-data-layer).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_site_regions", scope = tenant)]
pub(crate) struct SiteRegionRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    /// Website (nút của cây tổ chức).
    pub org_id: Uuid,
    /// `header` hay `footer`.
    pub region: String,
    pub locale: String,
    /// `base` hay ID bản chủ đề.
    pub variant_slot: String,
    /// Bố cục đã đăng (công khai).
    pub layout: Option<String>,
    /// Bản nháp đang sửa.
    pub draft_layout: Option<String>,
    pub published_at: Option<Timestamp>,
    pub updated_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
