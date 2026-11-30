//! Bảng `newsletter_suppressions`: địa chỉ không bao giờ nhận mail chiến dịch.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "newsletter_suppressions", scope = tenant)]
pub(crate) struct SuppressionRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: TenantKey,
    /// Email đã chuẩn hoá, unique.
    pub email: String,
    /// `hard_bounce`, `soft_bounce`, `complaint` hoặc `manual`.
    pub reason: String,
    /// Ghi chú của quản trị viên hay mã lỗi SMTP.
    pub note: Option<String>,
    pub created_at: Timestamp,
}
