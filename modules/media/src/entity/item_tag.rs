//! Bảng `media_item_tag`: item nào mang nhãn nào.

use autoxide_kernel::db::{Record, TenantKey};
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "media_item_tag", scope = tenant)]
pub(crate) struct Model {
    /// Khách sở hữu dòng (bước 33), cột đầu của khoá chính.
    pub tenant_id: TenantKey,
    pub item_id: Uuid,
    pub tag_id: Uuid,
}
