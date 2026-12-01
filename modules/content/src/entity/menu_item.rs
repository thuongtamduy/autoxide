//! Bảng `content_menu_items`: một mục của menu (cây nhiều tầng).

use uuid::Uuid;

/// Dòng của `content_menu_items` (lớp `db` của kernel, D-20261126-kernel-data-layer).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_menu_items", scope = tenant)]
pub(crate) struct MenuItemRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub menu_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub sort_order: i32,
    pub label: String,
    pub target_entry_id: Option<Uuid>,
    pub target_term_id: Option<Uuid>,
    pub target_url: Option<String>,
}
