//! Bảng `content_edit_locks`: ai đang sửa một mục, tới khi nào (bước 67).

use autoxide_kernel::time::Timestamp;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "content_edit_locks")]
pub struct Model {
    /// Khách sở hữu dòng (bước 33), cột đầu của khoá chính.
    #[sea_orm(primary_key, auto_increment = false)]
    pub tenant_id: Uuid,
    #[sea_orm(primary_key, auto_increment = false)]
    pub entry_id: Uuid,
    pub user_id: Uuid,
    pub api_key_id: Option<Uuid>,
    pub acquired_at: Timestamp,
    pub expires_at: Timestamp,
}

impl ActiveModelBehavior for ActiveModel {}

impl autoxide_kernel::tenancy::TenantScoped for Entity {
    fn tenant_column() -> Self::Column {
        Column::TenantId
    }
}

/// Dòng của `content_edit_locks` qua lớp `db` của kernel (D-20261126-kernel-data-layer). Entity SeaORM ở trên còn cho phần
/// chưa chuyển; bỏ khi module chuyển xong.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_edit_locks", scope = tenant)]
pub(crate) struct EditLockRow {
    /// Khách sở hữu dòng (bước 33), cột đầu của khoá chính.
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub entry_id: Uuid,
    pub user_id: Uuid,
    pub api_key_id: Option<Uuid>,
    pub acquired_at: Timestamp,
    pub expires_at: Timestamp,
}

// Cầu tạm giữa entity SeaORM và `Record` trong lúc module chuyển dần (bỏ cùng entity).
impl From<Model> for EditLockRow {
    fn from(row: Model) -> Self {
        EditLockRow {
            tenant_id: autoxide_kernel::db::TenantKey::new(
                autoxide_kernel::tenancy::TenantId::from_uuid(row.tenant_id),
            ),
            entry_id: row.entry_id,
            user_id: row.user_id,
            api_key_id: row.api_key_id,
            acquired_at: row.acquired_at,
            expires_at: row.expires_at,
        }
    }
}

impl From<EditLockRow> for Model {
    fn from(row: EditLockRow) -> Self {
        Model {
            tenant_id: row.tenant_id.as_uuid(),
            entry_id: row.entry_id,
            user_id: row.user_id,
            api_key_id: row.api_key_id,
            acquired_at: row.acquired_at,
            expires_at: row.expires_at,
        }
    }
}
