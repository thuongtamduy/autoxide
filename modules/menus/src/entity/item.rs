//! Bảng `menus_items`: một mục của menu (cây nhiều tầng, thứ tự theo `position`).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Một mục của menu.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "menus_items", scope = tenant)]
pub(crate) struct Item {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: TenantKey,
    pub menu_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub position: i32,
    pub label: String,
    pub url: Option<String>,
    pub ref_kind: Option<String>,
    pub ref_id: Option<String>,
    pub auto_children: bool,
    pub auto_children_limit: Option<i32>,
    pub icon: Option<String>,
    pub highlight: Option<String>,
    pub badge_text: Option<String>,
    pub badge_tone: Option<String>,
    pub badge_from: Option<Timestamp>,
    pub badge_until: Option<Timestamp>,
    pub feature_kind: Option<String>,
    pub feature_id: Option<String>,
}
