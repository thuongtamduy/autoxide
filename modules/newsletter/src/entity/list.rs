//! Bảng `newsletter_lists`: danh sách bản tin.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "newsletter_lists", scope = tenant)]
pub(crate) struct ListRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: TenantKey,
    /// Slug, unique: website gửi khi đăng ký.
    pub key: String,
    /// JSON `{en, vi}`.
    pub name: String,
    /// JSON `{en, vi}`.
    pub description: String,
    /// Đăng ký công khai phải xác nhận qua mail.
    pub double_opt_in: bool,
    /// Người lạ thấy và đăng ký được.
    pub public: bool,
    /// Chiến dịch cho bài mới: `off`, `draft` hoặc `send`.
    pub new_posts: String,
    /// Chỉ bài mới bằng ngôn ngữ này (`en`/`vi`); `None`: mọi ngôn ngữ.
    pub new_post_locale: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
