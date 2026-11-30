//! Bảng `newsletter_subscribers`: một dòng cho mỗi địa chỉ email, dùng chung cho mọi danh sách.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "newsletter_subscribers", scope = tenant)]
pub(crate) struct SubscriberRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: TenantKey,
    /// Email đã chuẩn hoá (trim + chữ thường), unique.
    pub email: String,
    pub name: Option<String>,
    /// Ngôn ngữ của mail xác nhận và chân thư: `en` hoặc `vi`.
    pub locale: String,
    /// `active` hoặc `blocked`.
    pub status: String,
    pub blocked_reason: Option<String>,
    /// JSON object do quản trị viên đặt.
    pub attributes: String,
    /// Số lần soft bounce từ lần bị chặn gần nhất.
    pub soft_bounces: i32,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
