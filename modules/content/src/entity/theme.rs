//! Bảng `content_themes`: phần ghi đè token giao diện của một nút (bước 67).

use autoxide_kernel::time::Timestamp;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "content_themes")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: Uuid,
    /// Nút của cây tổ chức (gốc = cả khách).
    pub org_id: Uuid,
    /// Object JSON tên token → giá trị (chỉ phần ghi đè).
    pub tokens: String,
    pub updated_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl ActiveModelBehavior for ActiveModel {}

impl autoxide_kernel::tenancy::TenantScoped for Entity {
    fn tenant_column() -> Self::Column {
        Column::TenantId
    }
}

/// Dòng của `content_themes` qua lớp `db` của kernel (D-20261126-kernel-data-layer). Entity SeaORM ở trên còn cho phần
/// chưa chuyển; bỏ khi module chuyển xong.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_themes", scope = tenant)]
pub(crate) struct ThemeRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    /// Nút của cây tổ chức (gốc = cả khách).
    pub org_id: Uuid,
    /// Object JSON tên token → giá trị (chỉ phần ghi đè).
    pub tokens: String,
    pub updated_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

// Cầu tạm giữa entity SeaORM và `Record` trong lúc module chuyển dần (bỏ cùng entity).
impl From<Model> for ThemeRow {
    fn from(row: Model) -> Self {
        ThemeRow {
            id: row.id,
            tenant_id: autoxide_kernel::db::TenantKey::new(
                autoxide_kernel::tenancy::TenantId::from_uuid(row.tenant_id),
            ),
            org_id: row.org_id,
            tokens: row.tokens,
            updated_by: row.updated_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

impl From<ThemeRow> for Model {
    fn from(row: ThemeRow) -> Self {
        Model {
            id: row.id,
            tenant_id: row.tenant_id.as_uuid(),
            org_id: row.org_id,
            tokens: row.tokens,
            updated_by: row.updated_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}
