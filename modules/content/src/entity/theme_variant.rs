//! Bảng `content_theme_variants`: bản chủ đề theo lịch của một website (bước 67, D-234).

use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Dòng của `content_theme_variants` (lớp `db` của kernel, D-20261126-kernel-data-layer).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_theme_variants", scope = tenant)]
pub(crate) struct ThemeVariantRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    /// Website (nút của cây tổ chức).
    pub org_id: Uuid,
    pub name: String,
    /// Object JSON: token ghi đè.
    pub overrides: String,
    pub effect: Option<String>,
    pub effect_intensity: Option<String>,
    /// Object JSON: lịch (`theme::schedule`).
    pub schedule: String,
    pub starts_at: Option<Timestamp>,
    pub ends_at: Option<Timestamp>,
    pub priority: i32,
    pub status: String,
    pub preset_key: Option<String>,
    pub created_by: Option<Uuid>,
    pub updated_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
