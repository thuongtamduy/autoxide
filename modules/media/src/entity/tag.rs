//! Bảng `media_tag`: nhãn gắn cho item (D-094).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "media_tag", scope = tenant)]
pub(crate) struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: TenantKey,
    pub name: String,
    /// `search::normalize(name)`: chặn trùng không phân biệt hoa thường, tìm và sắp.
    pub name_key: String,
    /// `search::fold(name)` (bỏ dấu): để tìm (D-104).
    pub search_key: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
