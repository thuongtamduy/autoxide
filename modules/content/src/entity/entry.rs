//! Bảng `content_entries`: bản nháp làm việc của mỗi mục (bài, trang; mỗi bản dịch một dòng).

use autoxide_kernel::time::Timestamp;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "content_entries")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: Uuid,
    /// Nút sở hữu (bước 34); gốc = ID của khách. Luôn có giá trị.
    pub org_id: Option<Uuid>,
    /// `post` hoặc `page`.
    pub kind: String,
    /// Loại nội dung tự định nghĩa của mục `kind = custom` (bước 67, D-235).
    pub type_id: Option<Uuid>,
    pub locale: String,
    pub translation_group_id: Uuid,
    pub parent_id: Option<Uuid>,
    /// `parent_id`, hoặc UUID toàn số 0 khi không có cha (để unique chặn được trang gốc trùng).
    pub parent_key: Uuid,
    /// `draft`, `published` hoặc `archived`.
    pub status: String,
    pub has_unpublished_changes: bool,
    pub title: String,
    pub slug: String,
    pub excerpt: String,
    /// JSON của thân bài (xem `body.rs`).
    pub body: String,
    pub body_schema_version: i32,
    pub plain_text: String,
    pub search_key: String,
    pub word_count: i32,
    pub reading_time_minutes: i32,
    pub featured_media_id: Option<Uuid>,
    pub featured_media_alt: String,
    pub meta_title: String,
    pub meta_description: String,
    pub og_media_id: Option<Uuid>,
    pub canonical_url: String,
    pub noindex: bool,
    pub created_by: Option<Uuid>,
    /// API key đã tạo mục (`NULL`: tạo bằng phiên đăng nhập). Cùng `created_by` quyết định
    /// "mục của chính bên gọi" cho `content.write_own` / `content.publish_own`.
    pub created_by_api_key_id: Option<Uuid>,
    /// Nội dung do AI tạo (máy chủ dịch, hay bên gọi tự khai).
    pub ai_generated: bool,
    /// Một người viết hay sửa từ gợi ý của AI (Luật 134/2025/QH15, D-362); bỏ cần `content.publish`.
    pub ai_assisted: bool,
    /// Bị ẩn tạm vì vụ việc (D-363); `None`: không. Chỉ bộ nghe event của `compliance` đổi.
    pub restricted_at: Option<Timestamp>,
    /// Giá trị trường tự định nghĩa của khách (bước 51 P19), JSON; `None`: không có.
    pub custom_fields: Option<String>,
    /// Lúc bên viết xin duyệt (`NULL`: không xin, hay đã đăng / rút lại).
    pub review_requested_at: Option<Timestamp>,
    pub review_requested_by: Option<Uuid>,
    /// Bản dịch do máy chủ dịch từ revision này của bản gốc (D-109); `NULL`: không phải.
    pub translated_from_revision_id: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub revised_at: Timestamp,
}

impl ActiveModelBehavior for ActiveModel {}

impl autoxide_kernel::tenancy::TenantScoped for Entity {
    fn tenant_column() -> Self::Column {
        Column::TenantId
    }
}

/// Dòng của `content_entries` qua lớp `db` của kernel (D-20261126-kernel-data-layer). Entity SeaORM ở trên còn cho phần
/// chưa chuyển; bỏ khi module chuyển xong.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_entries", scope = tenant)]
pub(crate) struct EntryRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    /// Nút sở hữu (bước 34); gốc = ID của khách. Luôn có giá trị.
    pub org_id: Option<Uuid>,
    /// `post` hoặc `page`.
    pub kind: String,
    /// Loại nội dung tự định nghĩa của mục `kind = custom` (bước 67, D-235).
    pub type_id: Option<Uuid>,
    pub locale: String,
    pub translation_group_id: Uuid,
    pub parent_id: Option<Uuid>,
    /// `parent_id`, hoặc UUID toàn số 0 khi không có cha (để unique chặn được trang gốc trùng).
    pub parent_key: Uuid,
    /// `draft`, `published` hoặc `archived`.
    pub status: String,
    pub has_unpublished_changes: bool,
    pub title: String,
    pub slug: String,
    pub excerpt: String,
    /// JSON của thân bài (xem `body.rs`).
    pub body: String,
    pub body_schema_version: i32,
    pub plain_text: String,
    pub search_key: String,
    pub word_count: i32,
    pub reading_time_minutes: i32,
    pub featured_media_id: Option<Uuid>,
    pub featured_media_alt: String,
    pub meta_title: String,
    pub meta_description: String,
    pub og_media_id: Option<Uuid>,
    pub canonical_url: String,
    pub noindex: bool,
    pub created_by: Option<Uuid>,
    /// API key đã tạo mục (`NULL`: tạo bằng phiên đăng nhập). Cùng `created_by` quyết định
    /// "mục của chính bên gọi" cho `content.write_own` / `content.publish_own`.
    pub created_by_api_key_id: Option<Uuid>,
    /// Nội dung do AI tạo (máy chủ dịch, hay bên gọi tự khai).
    pub ai_generated: bool,
    /// Một người viết hay sửa từ gợi ý của AI (Luật 134/2025/QH15, D-362); bỏ cần `content.publish`.
    pub ai_assisted: bool,
    /// Bị ẩn tạm vì vụ việc (D-363); `None`: không. Chỉ bộ nghe event của `compliance` đổi.
    pub restricted_at: Option<Timestamp>,
    /// Giá trị trường tự định nghĩa của khách (bước 51 P19), JSON; `None`: không có.
    pub custom_fields: Option<String>,
    /// Lúc bên viết xin duyệt (`NULL`: không xin, hay đã đăng / rút lại).
    pub review_requested_at: Option<Timestamp>,
    pub review_requested_by: Option<Uuid>,
    /// Bản dịch do máy chủ dịch từ revision này của bản gốc (D-109); `NULL`: không phải.
    pub translated_from_revision_id: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub revised_at: Timestamp,
}
