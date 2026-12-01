//! Bảng `content_authors`: hồ sơ tác giả của `content`.

use autoxide_kernel::time::Timestamp;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "content_authors")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: Uuid,
    /// Tài khoản gắn với hồ sơ (không foreign key sang `auth`); để trống được.
    pub user_id: Option<Uuid>,
    pub display_name: String,
    pub slug: String,
    pub bio: String,
    pub avatar_media_id: Option<Uuid>,
    pub website_url: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl ActiveModelBehavior for ActiveModel {}

impl autoxide_kernel::tenancy::TenantScoped for Entity {
    fn tenant_column() -> Self::Column {
        Column::TenantId
    }
}

/// Dòng của `content_authors` qua lớp `db` của kernel (D-20261126-kernel-data-layer). Entity SeaORM ở trên còn cho phần
/// chưa chuyển; bỏ khi module chuyển xong.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_authors", scope = tenant)]
pub(crate) struct AuthorRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    /// Tài khoản gắn với hồ sơ (không foreign key sang `auth`); để trống được.
    pub user_id: Option<Uuid>,
    pub display_name: String,
    pub slug: String,
    pub bio: String,
    pub avatar_media_id: Option<Uuid>,
    pub website_url: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

// Cầu tạm giữa entity SeaORM và `Record` trong lúc module chuyển dần (bỏ cùng entity).
impl From<Model> for AuthorRow {
    fn from(row: Model) -> Self {
        AuthorRow {
            id: row.id,
            tenant_id: autoxide_kernel::db::TenantKey::new(
                autoxide_kernel::tenancy::TenantId::from_uuid(row.tenant_id),
            ),
            user_id: row.user_id,
            display_name: row.display_name,
            slug: row.slug,
            bio: row.bio,
            avatar_media_id: row.avatar_media_id,
            website_url: row.website_url,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

impl From<AuthorRow> for Model {
    fn from(row: AuthorRow) -> Self {
        Model {
            id: row.id,
            tenant_id: row.tenant_id.as_uuid(),
            user_id: row.user_id,
            display_name: row.display_name,
            slug: row.slug,
            bio: row.bio,
            avatar_media_id: row.avatar_media_id,
            website_url: row.website_url,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}
