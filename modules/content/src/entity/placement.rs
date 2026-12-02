//! Bảng `content_placements`: vị trí hiển thị banner theo khoá (bước 55).

use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Dòng của `content_placements` (lớp `db` của kernel).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_placements", scope = tenant)]
pub(crate) struct PlacementRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub key: String,
    pub name: String,
    pub description: String,
    pub max_items: i32,
    /// `site` (hay `seller_store`).
    pub audience: String,
    /// `single`, `carousel`, `grid`, `stack`, `strip`, `popup`.
    pub display: String,
    /// JSON object, theo `display`.
    pub display_settings: String,
    /// `image`, `text`, `any`.
    pub accepts: String,
    pub ratio_w: Option<i32>,
    pub ratio_h: Option<i32>,
    pub mobile_ratio_w: Option<i32>,
    pub mobile_ratio_h: Option<i32>,
    pub min_width: Option<i32>,
    pub min_height: Option<i32>,
    /// `all`, `desktop`, `mobile`.
    pub devices: String,
    /// JSON mảng loại trang.
    pub page_kinds: String,
    pub preset_key: Option<String>,
    pub active: bool,
    pub created_at: Timestamp,
    /// Phiên bản (`ETag`).
    pub updated_at: Timestamp,
}
