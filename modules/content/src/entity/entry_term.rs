//! Bảng `content_entry_terms`: mục mang term nào (term đầu là chính).

use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "content_entry_terms")]
pub struct Model {
    /// Khách sở hữu dòng (bước 33), cột đầu của khoá chính.
    #[sea_orm(primary_key, auto_increment = false)]
    pub tenant_id: Uuid,
    #[sea_orm(primary_key, auto_increment = false)]
    pub entry_id: Uuid,
    #[sea_orm(primary_key, auto_increment = false)]
    pub term_id: Uuid,
    pub sort_order: i32,
}

impl ActiveModelBehavior for ActiveModel {}

impl autoxide_kernel::tenancy::TenantScoped for Entity {
    fn tenant_column() -> Self::Column {
        Column::TenantId
    }
}

/// Dòng của `content_entry_terms` qua lớp `db` của kernel (D-20261126-kernel-data-layer). Entity SeaORM ở trên còn cho phần
/// chưa chuyển; bỏ khi module chuyển xong.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_entry_terms", scope = tenant)]
pub(crate) struct EntryTermRow {
    /// Khách sở hữu dòng (bước 33), cột đầu của khoá chính.
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub entry_id: Uuid,
    pub term_id: Uuid,
    pub sort_order: i32,
}

// Cầu tạm giữa entity SeaORM và `Record` trong lúc module chuyển dần (bỏ cùng entity).
impl From<Model> for EntryTermRow {
    fn from(row: Model) -> Self {
        EntryTermRow {
            tenant_id: autoxide_kernel::db::TenantKey::new(
                autoxide_kernel::tenancy::TenantId::from_uuid(row.tenant_id),
            ),
            entry_id: row.entry_id,
            term_id: row.term_id,
            sort_order: row.sort_order,
        }
    }
}

impl From<EntryTermRow> for Model {
    fn from(row: EntryTermRow) -> Self {
        Model {
            tenant_id: row.tenant_id.as_uuid(),
            entry_id: row.entry_id,
            term_id: row.term_id,
            sort_order: row.sort_order,
        }
    }
}
