//! Bảng `content_types`: loại nội dung tự định nghĩa của khách (bước 67, D-235).

use autoxide_kernel::time::Timestamp;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "content_types")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: Uuid,
    /// Website của loại (nút; gốc = cả khách).
    pub org_id: Uuid,
    /// `snake_case`, không đổi khi loại đã có mục.
    pub key: String,
    /// JSON: `{"one": {lang: nhãn}, "many": {lang: nhãn}}`.
    pub labels: String,
    pub icon: String,
    pub routable: bool,
    pub path_prefix: Option<String>,
    pub body: String,
    pub has_seo: bool,
    pub listable: bool,
    pub active: bool,
    /// Bố cục mẫu của trang chi tiết (JSON trong `text`), chỉ loại có trang; `NULL`: không có.
    pub detail_layout: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl ActiveModelBehavior for ActiveModel {}

impl autoxide_kernel::tenancy::TenantScoped for Entity {
    fn tenant_column() -> Self::Column {
        Column::TenantId
    }
}

/// Dòng của `content_types` qua lớp `db` của kernel (D-20261126-kernel-data-layer). Entity SeaORM ở trên còn cho phần
/// chưa chuyển; bỏ khi module chuyển xong.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_types", scope = tenant)]
pub(crate) struct ContentTypeRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    /// Website của loại (nút; gốc = cả khách).
    pub org_id: Uuid,
    /// `snake_case`, không đổi khi loại đã có mục.
    pub key: String,
    /// JSON: `{"one": {lang: nhãn}, "many": {lang: nhãn}}`.
    pub labels: String,
    pub icon: String,
    pub routable: bool,
    pub path_prefix: Option<String>,
    pub body: String,
    pub has_seo: bool,
    pub listable: bool,
    pub active: bool,
    /// Bố cục mẫu của trang chi tiết (JSON trong `text`), chỉ loại có trang; `NULL`: không có.
    pub detail_layout: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

// Cầu tạm giữa entity SeaORM và `Record` trong lúc module chuyển dần (bỏ cùng entity).
impl From<Model> for ContentTypeRow {
    fn from(row: Model) -> Self {
        ContentTypeRow {
            id: row.id,
            tenant_id: autoxide_kernel::db::TenantKey::new(
                autoxide_kernel::tenancy::TenantId::from_uuid(row.tenant_id),
            ),
            org_id: row.org_id,
            key: row.key,
            labels: row.labels,
            icon: row.icon,
            routable: row.routable,
            path_prefix: row.path_prefix,
            body: row.body,
            has_seo: row.has_seo,
            listable: row.listable,
            active: row.active,
            detail_layout: row.detail_layout,
            created_by: row.created_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

impl From<ContentTypeRow> for Model {
    fn from(row: ContentTypeRow) -> Self {
        Model {
            id: row.id,
            tenant_id: row.tenant_id.as_uuid(),
            org_id: row.org_id,
            key: row.key,
            labels: row.labels,
            icon: row.icon,
            routable: row.routable,
            path_prefix: row.path_prefix,
            body: row.body,
            has_seo: row.has_seo,
            listable: row.listable,
            active: row.active,
            detail_layout: row.detail_layout,
            created_by: row.created_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}
