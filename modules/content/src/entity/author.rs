//! Bảng `content_authors`: hồ sơ tác giả của `content`.

use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Dòng của `content_authors` (lớp `db` của kernel, D-20261126-kernel-data-layer).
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
