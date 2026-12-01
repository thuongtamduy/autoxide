//! Bảng `content_page_templates`: trang mẫu của khách (bước 67).

use autoxide_kernel::time::Timestamp;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "content_page_templates")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: Uuid,
    pub org_id: Uuid,
    pub industry: String,
    pub locale: String,
    pub name: String,
    pub description: String,
    /// Bố cục khối JSON.
    pub layout: String,
    pub preset_key: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
}

impl ActiveModelBehavior for ActiveModel {}

impl autoxide_kernel::tenancy::TenantScoped for Entity {
    fn tenant_column() -> Self::Column {
        Column::TenantId
    }
}

/// Dòng của `content_page_templates` qua lớp `db` của kernel (D-20261126-kernel-data-layer). Entity SeaORM ở trên còn cho phần
/// chưa chuyển; bỏ khi module chuyển xong.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_page_templates", scope = tenant)]
pub(crate) struct PageTemplateRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub org_id: Uuid,
    pub industry: String,
    pub locale: String,
    pub name: String,
    pub description: String,
    /// Bố cục khối JSON.
    pub layout: String,
    pub preset_key: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
}

// Cầu tạm giữa entity SeaORM và `Record` trong lúc module chuyển dần (bỏ cùng entity).
impl From<Model> for PageTemplateRow {
    fn from(row: Model) -> Self {
        PageTemplateRow {
            id: row.id,
            tenant_id: autoxide_kernel::db::TenantKey::new(
                autoxide_kernel::tenancy::TenantId::from_uuid(row.tenant_id),
            ),
            org_id: row.org_id,
            industry: row.industry,
            locale: row.locale,
            name: row.name,
            description: row.description,
            layout: row.layout,
            preset_key: row.preset_key,
            created_by: row.created_by,
            created_at: row.created_at,
        }
    }
}

impl From<PageTemplateRow> for Model {
    fn from(row: PageTemplateRow) -> Self {
        Model {
            id: row.id,
            tenant_id: row.tenant_id.as_uuid(),
            org_id: row.org_id,
            industry: row.industry,
            locale: row.locale,
            name: row.name,
            description: row.description,
            layout: row.layout,
            preset_key: row.preset_key,
            created_by: row.created_by,
            created_at: row.created_at,
        }
    }
}
