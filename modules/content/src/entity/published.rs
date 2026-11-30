//! Bảng `content_published`: bản công khai của mục (chỉ có khi đang công khai).

use autoxide_kernel::time::Timestamp;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "content_published")]
pub struct Model {
    /// Khách sở hữu dòng (bước 33), cột đầu của khoá chính.
    #[sea_orm(primary_key, auto_increment = false)]
    pub tenant_id: Uuid,
    /// Nút sở hữu, chép từ mục khi đăng (bước 34): đọc công khai lọc theo website.
    pub org_id: Option<Uuid>,
    #[sea_orm(primary_key, auto_increment = false)]
    pub entry_id: Uuid,
    pub kind: String,
    /// Loại nội dung tự định nghĩa của mục `kind = custom` (bước 67, D-235).
    pub type_id: Option<Uuid>,
    pub locale: String,
    pub translation_group_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub revision_id: Uuid,
    /// Đường dẫn do máy chủ tính (`/gioi-thieu/doi-ngu`, `/blog/slug`).
    pub path: String,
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
    pub ai_generated: bool,
    /// Chép từ mục khi đăng (D-362).
    pub ai_assisted: bool,
    /// Bị ẩn tạm vì vụ việc (D-363): trang công khai trả 451, danh sách bỏ qua.
    pub restricted_at: Option<Timestamp>,
    /// Người (phiên đăng nhập, không phải API key) đã xác nhận duyệt nội dung do AI tạo khi đăng.
    pub ai_reviewed_by: Option<Uuid>,
    pub ai_reviewed_at: Option<Timestamp>,
    /// Ngày hiển thị là ngày đăng (sửa được).
    pub published_at: Timestamp,
    pub first_published_at: Timestamp,
    /// Lần cuối nội dung công khai đổi (cho sitemap `lastmod`, feed `updated`).
    pub content_modified_at: Timestamp,
    pub updated_at: Timestamp,
    /// Trường tự định nghĩa chép từ mục khi đăng (bước 51 P19); đọc công khai chỉ trả trường mức
    /// `public` đang bật.
    pub custom_fields: Option<String>,
}

impl ActiveModelBehavior for ActiveModel {}

impl autoxide_kernel::tenancy::TenantScoped for Entity {
    fn tenant_column() -> Self::Column {
        Column::TenantId
    }
}

/// Dòng của `content_published` qua lớp `db` của kernel (D-20261126-kernel-data-layer). Entity SeaORM ở trên còn cho phần
/// chưa chuyển; bỏ khi module chuyển xong.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_published", scope = tenant)]
pub(crate) struct PublishedRow {
    /// Khách sở hữu dòng (bước 33), cột đầu của khoá chính.
    pub tenant_id: autoxide_kernel::db::TenantKey,
    /// Nút sở hữu, chép từ mục khi đăng (bước 34): đọc công khai lọc theo website.
    pub org_id: Option<Uuid>,
    pub entry_id: Uuid,
    pub kind: String,
    /// Loại nội dung tự định nghĩa của mục `kind = custom` (bước 67, D-235).
    pub type_id: Option<Uuid>,
    pub locale: String,
    pub translation_group_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub revision_id: Uuid,
    /// Đường dẫn do máy chủ tính (`/gioi-thieu/doi-ngu`, `/blog/slug`).
    pub path: String,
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
    pub ai_generated: bool,
    /// Chép từ mục khi đăng (D-362).
    pub ai_assisted: bool,
    /// Bị ẩn tạm vì vụ việc (D-363): trang công khai trả 451, danh sách bỏ qua.
    pub restricted_at: Option<Timestamp>,
    /// Người (phiên đăng nhập, không phải API key) đã xác nhận duyệt nội dung do AI tạo khi đăng.
    pub ai_reviewed_by: Option<Uuid>,
    pub ai_reviewed_at: Option<Timestamp>,
    /// Ngày hiển thị là ngày đăng (sửa được).
    pub published_at: Timestamp,
    pub first_published_at: Timestamp,
    /// Lần cuối nội dung công khai đổi (cho sitemap `lastmod`, feed `updated`).
    pub content_modified_at: Timestamp,
    pub updated_at: Timestamp,
    /// Trường tự định nghĩa chép từ mục khi đăng (bước 51 P19); đọc công khai chỉ trả trường mức
    /// `public` đang bật.
    pub custom_fields: Option<String>,
}

// Cầu tạm giữa entity SeaORM và `Record` trong lúc module chuyển dần (bỏ cùng entity).
impl From<Model> for PublishedRow {
    fn from(row: Model) -> Self {
        PublishedRow {
            tenant_id: autoxide_kernel::db::TenantKey::new(
                autoxide_kernel::tenancy::TenantId::from_uuid(row.tenant_id),
            ),
            org_id: row.org_id,
            entry_id: row.entry_id,
            kind: row.kind,
            type_id: row.type_id,
            locale: row.locale,
            translation_group_id: row.translation_group_id,
            parent_id: row.parent_id,
            revision_id: row.revision_id,
            path: row.path,
            title: row.title,
            slug: row.slug,
            excerpt: row.excerpt,
            body: row.body,
            body_schema_version: row.body_schema_version,
            plain_text: row.plain_text,
            search_key: row.search_key,
            word_count: row.word_count,
            reading_time_minutes: row.reading_time_minutes,
            featured_media_id: row.featured_media_id,
            featured_media_alt: row.featured_media_alt,
            meta_title: row.meta_title,
            meta_description: row.meta_description,
            og_media_id: row.og_media_id,
            canonical_url: row.canonical_url,
            noindex: row.noindex,
            ai_generated: row.ai_generated,
            ai_assisted: row.ai_assisted,
            restricted_at: row.restricted_at,
            ai_reviewed_by: row.ai_reviewed_by,
            ai_reviewed_at: row.ai_reviewed_at,
            published_at: row.published_at,
            first_published_at: row.first_published_at,
            content_modified_at: row.content_modified_at,
            updated_at: row.updated_at,
            custom_fields: row.custom_fields,
        }
    }
}

impl From<PublishedRow> for Model {
    fn from(row: PublishedRow) -> Self {
        Model {
            tenant_id: row.tenant_id.as_uuid(),
            org_id: row.org_id,
            entry_id: row.entry_id,
            kind: row.kind,
            type_id: row.type_id,
            locale: row.locale,
            translation_group_id: row.translation_group_id,
            parent_id: row.parent_id,
            revision_id: row.revision_id,
            path: row.path,
            title: row.title,
            slug: row.slug,
            excerpt: row.excerpt,
            body: row.body,
            body_schema_version: row.body_schema_version,
            plain_text: row.plain_text,
            search_key: row.search_key,
            word_count: row.word_count,
            reading_time_minutes: row.reading_time_minutes,
            featured_media_id: row.featured_media_id,
            featured_media_alt: row.featured_media_alt,
            meta_title: row.meta_title,
            meta_description: row.meta_description,
            og_media_id: row.og_media_id,
            canonical_url: row.canonical_url,
            noindex: row.noindex,
            ai_generated: row.ai_generated,
            ai_assisted: row.ai_assisted,
            restricted_at: row.restricted_at,
            ai_reviewed_by: row.ai_reviewed_by,
            ai_reviewed_at: row.ai_reviewed_at,
            published_at: row.published_at,
            first_published_at: row.first_published_at,
            content_modified_at: row.content_modified_at,
            updated_at: row.updated_at,
            custom_fields: row.custom_fields,
        }
    }
}
