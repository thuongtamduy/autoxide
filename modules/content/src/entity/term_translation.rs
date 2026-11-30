//! Bảng `content_term_translations`: tên, slug, mô tả của term theo ngôn ngữ.

use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "content_term_translations")]
pub struct Model {
    /// Khách sở hữu dòng (bước 33), cột đầu của khoá chính.
    #[sea_orm(primary_key, auto_increment = false)]
    pub tenant_id: Uuid,
    #[sea_orm(primary_key, auto_increment = false)]
    pub term_id: Uuid,
    #[sea_orm(primary_key, auto_increment = false)]
    pub locale: String,
    pub taxonomy: String,
    pub name: String,
    pub slug: String,
    pub description: String,
    pub meta_title: String,
    pub meta_description: String,
}

impl ActiveModelBehavior for ActiveModel {}

impl autoxide_kernel::tenancy::TenantScoped for Entity {
    fn tenant_column() -> Self::Column {
        Column::TenantId
    }
}

/// Dòng của `content_term_translations` qua lớp `db` của kernel (D-20261126-kernel-data-layer). Entity SeaORM ở trên còn cho phần
/// chưa chuyển; bỏ khi module chuyển xong.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_term_translations", scope = tenant)]
pub(crate) struct TermTranslationRow {
    /// Khách sở hữu dòng (bước 33), cột đầu của khoá chính.
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub term_id: Uuid,
    pub locale: String,
    pub taxonomy: String,
    pub name: String,
    pub slug: String,
    pub description: String,
    pub meta_title: String,
    pub meta_description: String,
}

// Cầu tạm giữa entity SeaORM và `Record` trong lúc module chuyển dần (bỏ cùng entity).
impl From<Model> for TermTranslationRow {
    fn from(row: Model) -> Self {
        TermTranslationRow {
            tenant_id: autoxide_kernel::db::TenantKey::new(
                autoxide_kernel::tenancy::TenantId::from_uuid(row.tenant_id),
            ),
            term_id: row.term_id,
            locale: row.locale,
            taxonomy: row.taxonomy,
            name: row.name,
            slug: row.slug,
            description: row.description,
            meta_title: row.meta_title,
            meta_description: row.meta_description,
        }
    }
}

impl From<TermTranslationRow> for Model {
    fn from(row: TermTranslationRow) -> Self {
        Model {
            tenant_id: row.tenant_id.as_uuid(),
            term_id: row.term_id,
            locale: row.locale,
            taxonomy: row.taxonomy,
            name: row.name,
            slug: row.slug,
            description: row.description,
            meta_title: row.meta_title,
            meta_description: row.meta_description,
        }
    }
}
