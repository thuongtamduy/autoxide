//! Bảng `content_not_found_paths`: số lượt hỏi đường dẫn không có, theo website và ngày (bước 67).

use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "content_not_found_paths")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: Uuid,
    pub org_id: Uuid,
    pub path_hash: String,
    pub locale: String,
    pub path: String,
    /// `YYYY-MM-DD` (UTC).
    pub day: String,
    pub hits: i64,
}

impl ActiveModelBehavior for ActiveModel {}

impl autoxide_kernel::tenancy::TenantScoped for Entity {
    fn tenant_column() -> Self::Column {
        Column::TenantId
    }
}

/// Dòng của `content_not_found_paths` qua lớp `db` của kernel (D-20261126-kernel-data-layer). Entity SeaORM ở trên còn cho phần
/// chưa chuyển; bỏ khi module chuyển xong.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_not_found_paths", scope = tenant)]
pub(crate) struct NotFoundPathRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub org_id: Uuid,
    pub path_hash: String,
    pub locale: String,
    pub path: String,
    /// `YYYY-MM-DD` (UTC).
    pub day: String,
    pub hits: i64,
}

// Cầu tạm giữa entity SeaORM và `Record` trong lúc module chuyển dần (bỏ cùng entity).
impl From<Model> for NotFoundPathRow {
    fn from(row: Model) -> Self {
        NotFoundPathRow {
            id: row.id,
            tenant_id: autoxide_kernel::db::TenantKey::new(
                autoxide_kernel::tenancy::TenantId::from_uuid(row.tenant_id),
            ),
            org_id: row.org_id,
            path_hash: row.path_hash,
            locale: row.locale,
            path: row.path,
            day: row.day,
            hits: row.hits,
        }
    }
}

impl From<NotFoundPathRow> for Model {
    fn from(row: NotFoundPathRow) -> Self {
        Model {
            id: row.id,
            tenant_id: row.tenant_id.as_uuid(),
            org_id: row.org_id,
            path_hash: row.path_hash,
            locale: row.locale,
            path: row.path,
            day: row.day,
            hits: row.hits,
        }
    }
}
