//! Bảng `content_tree_locks`: một dòng mỗi ngôn ngữ; mọi thay đổi cây trang của ngôn ngữ đó
//! cập nhật dòng này trước, nên chạy lần lượt.

use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "content_tree_locks")]
pub struct Model {
    /// Khách sở hữu dòng (bước 33), cột đầu của khoá chính.
    #[sea_orm(primary_key, auto_increment = false)]
    pub tenant_id: Uuid,
    #[sea_orm(primary_key, auto_increment = false)]
    pub locale: String,
    pub version: i64,
}

impl ActiveModelBehavior for ActiveModel {}

impl autoxide_kernel::tenancy::TenantScoped for Entity {
    fn tenant_column() -> Self::Column {
        Column::TenantId
    }
}

/// Dòng của `content_tree_locks` qua lớp `db` của kernel (D-20261126-kernel-data-layer). Entity SeaORM ở trên còn cho phần
/// chưa chuyển; bỏ khi module chuyển xong.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_tree_locks", scope = tenant)]
pub(crate) struct TreeLockRow {
    /// Khách sở hữu dòng (bước 33), cột đầu của khoá chính.
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub locale: String,
    pub version: i64,
}

// Cầu tạm giữa entity SeaORM và `Record` trong lúc module chuyển dần (bỏ cùng entity).
impl From<Model> for TreeLockRow {
    fn from(row: Model) -> Self {
        TreeLockRow {
            tenant_id: autoxide_kernel::db::TenantKey::new(autoxide_kernel::tenancy::TenantId::from_uuid(row.tenant_id)),
            locale: row.locale,
            version: row.version,
        }
    }
}

impl From<TreeLockRow> for Model {
    fn from(row: TreeLockRow) -> Self {
        Model {
            tenant_id: row.tenant_id.as_uuid(),
            locale: row.locale,
            version: row.version,
        }
    }
}
