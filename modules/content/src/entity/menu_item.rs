//! Bảng `content_menu_items`: một mục của menu (cây nhiều tầng).

use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "content_menu_items")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: Uuid,
    pub menu_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub sort_order: i32,
    pub label: String,
    pub target_entry_id: Option<Uuid>,
    pub target_term_id: Option<Uuid>,
    pub target_url: Option<String>,
}

impl ActiveModelBehavior for ActiveModel {}

impl autoxide_kernel::tenancy::TenantScoped for Entity {
    fn tenant_column() -> Self::Column {
        Column::TenantId
    }
}

/// Dòng của `content_menu_items` qua lớp `db` của kernel (D-20261126-kernel-data-layer). Entity SeaORM ở trên còn cho phần
/// chưa chuyển; bỏ khi module chuyển xong.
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

// Cầu tạm giữa entity SeaORM và `Record` trong lúc module chuyển dần (bỏ cùng entity).
impl From<Model> for MenuItemRow {
    fn from(row: Model) -> Self {
        MenuItemRow {
            id: row.id,
            tenant_id: autoxide_kernel::db::TenantKey::new(
                autoxide_kernel::tenancy::TenantId::from_uuid(row.tenant_id),
            ),
            menu_id: row.menu_id,
            parent_id: row.parent_id,
            sort_order: row.sort_order,
            label: row.label,
            target_entry_id: row.target_entry_id,
            target_term_id: row.target_term_id,
            target_url: row.target_url,
        }
    }
}

impl From<MenuItemRow> for Model {
    fn from(row: MenuItemRow) -> Self {
        Model {
            id: row.id,
            tenant_id: row.tenant_id.as_uuid(),
            menu_id: row.menu_id,
            parent_id: row.parent_id,
            sort_order: row.sort_order,
            label: row.label,
            target_entry_id: row.target_entry_id,
            target_term_id: row.target_term_id,
            target_url: row.target_url,
        }
    }
}
