//! Bảng `content_redirects`: chuyển hướng từ một đường dẫn cũ.

use autoxide_kernel::time::Timestamp;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "content_redirects")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: Uuid,
    pub locale: String,
    pub from_path: String,
    /// Đích là một mục (theo ID: không thành chuỗi chuyển hướng)…
    pub to_entry_id: Option<Uuid>,
    /// …hoặc một địa chỉ.
    pub to_url: Option<String>,
    /// 301, 302, 307, 308, hoặc 410 (đã gỡ).
    pub status_code: i32,
    /// `auto`, `manual` hoặc `gone`.
    pub source: String,
    /// Khoá tìm (`search::fold` của đường dẫn cũ và địa chỉ đích): `q` của danh sách.
    pub search_key: String,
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

/// Dòng của `content_redirects` qua lớp `db` của kernel (D-20261126-kernel-data-layer). Entity SeaORM ở trên còn cho phần
/// chưa chuyển; bỏ khi module chuyển xong.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_redirects", scope = tenant)]
pub(crate) struct RedirectRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub locale: String,
    pub from_path: String,
    /// Đích là một mục (theo ID: không thành chuỗi chuyển hướng)…
    pub to_entry_id: Option<Uuid>,
    /// …hoặc một địa chỉ.
    pub to_url: Option<String>,
    /// 301, 302, 307, 308, hoặc 410 (đã gỡ).
    pub status_code: i32,
    /// `auto`, `manual` hoặc `gone`.
    pub source: String,
    /// Khoá tìm (`search::fold` của đường dẫn cũ và địa chỉ đích): `q` của danh sách.
    pub search_key: String,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

// Cầu tạm giữa entity SeaORM và `Record` trong lúc module chuyển dần (bỏ cùng entity).
impl From<Model> for RedirectRow {
    fn from(row: Model) -> Self {
        RedirectRow {
            id: row.id,
            tenant_id: autoxide_kernel::db::TenantKey::new(
                autoxide_kernel::tenancy::TenantId::from_uuid(row.tenant_id),
            ),
            locale: row.locale,
            from_path: row.from_path,
            to_entry_id: row.to_entry_id,
            to_url: row.to_url,
            status_code: row.status_code,
            source: row.source,
            search_key: row.search_key,
            created_by: row.created_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

impl From<RedirectRow> for Model {
    fn from(row: RedirectRow) -> Self {
        Model {
            id: row.id,
            tenant_id: row.tenant_id.as_uuid(),
            locale: row.locale,
            from_path: row.from_path,
            to_entry_id: row.to_entry_id,
            to_url: row.to_url,
            status_code: row.status_code,
            source: row.source,
            search_key: row.search_key,
            created_by: row.created_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}
