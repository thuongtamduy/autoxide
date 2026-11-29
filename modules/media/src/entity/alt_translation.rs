//! Bảng `media_alt_translations`: `alt` của một item bằng một ngôn ngữ khác ngôn ngữ mặc định
//! (D-202). `media_item.alt` vẫn là bản mặc định, dùng khi ngôn ngữ được hỏi chưa có bản dịch.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "media_alt_translations", scope = tenant)]
pub(crate) struct Model {
    /// Khách sở hữu dòng (bước 33), cột đầu của khoá chính.
    pub tenant_id: TenantKey,
    pub media_id: Uuid,
    /// Mã BCP 47, đúng như khai trong `AUTOXIDE_MEDIA_ALT_LOCALES`.
    pub locale: String,
    pub alt: String,
    pub updated_at: Timestamp,
}
