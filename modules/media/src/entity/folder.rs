//! Bảng `media_folder`: thư mục, lồng nhau được.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "media_folder", scope = tenant)]
pub(crate) struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: TenantKey,
    /// `entity::ROOT` khi nằm ở gốc.
    pub parent_id: Uuid,
    pub name: String,
    pub name_key: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
