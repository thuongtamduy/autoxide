//! Bảng `media_item`: một item của thư viện (ảnh, video, âm thanh, tài liệu).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "media_item", scope = tenant)]
pub(crate) struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: TenantKey,
    /// `entity::ROOT` khi ở thư mục gốc.
    pub folder_id: Uuid,
    pub name: String,
    /// `search::fold(name)` (viết thường, bỏ dấu): để tìm và sắp theo tên (D-104).
    pub name_key: String,
    pub content_type: String,
    pub size: i64,
    pub sha256: String,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub alt: String,
    pub title: String,
    pub caption: String,
    /// Ảnh chỉ để trang trí: `alt` để trống có chủ ý (D-267).
    pub decorative: bool,
    /// `alt` mặc định viết từ gợi ý của AI (Luật 134/2025/QH15, D-362).
    pub alt_ai_assisted: bool,
    /// `private` hoặc `public`.
    pub visibility: String,
    pub version_id: Uuid,
    pub uploaded_by: Option<Uuid>,
    /// Nút sở hữu item (bước 34); gốc = ID của khách. Luôn có giá trị.
    pub org_id: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub trashed_at: Option<Timestamp>,
}

impl Model {
    /// Khoá nội dung hiện tại ở nơi lưu.
    pub(crate) fn storage_key(&self) -> String {
        storage_key(self.id, self.version_id)
    }
}

/// Khoá ở nơi lưu của phiên bản `version_id` của item `id`. Mọi khoá của module nằm
/// dưới `media/`; module không bao giờ đụng khoá khác.
pub(crate) fn storage_key(id: Uuid, version_id: Uuid) -> String {
    format!("{KEY_PREFIX}{id}/{version_id}")
}

/// Tiền tố mọi khoá của module ở nơi lưu.
pub(crate) const KEY_PREFIX: &str = "media/";
