//! Bảng `forms_exports`: bản xuất CSV chạy bằng job.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "forms_exports", scope = tenant)]
pub(crate) struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: TenantKey,
    pub form_id: Uuid,
    /// Người yêu cầu; tài khoản bị xoá thì `NULL`.
    pub requested_by: Option<Uuid>,
    /// Như tham số `status` của bản xuất đồng bộ; `NULL`: mọi trạng thái trừ `spam`.
    pub status_filter: Option<String>,
    /// `pending`, `running`, `ready` hoặc `failed`.
    pub state: String,
    pub row_count: Option<i64>,
    /// Số byte của file.
    pub size: Option<i64>,
    /// Khoá của file ở nơi lưu, khi đã ghi.
    pub storage_key: Option<String>,
    pub created_at: Timestamp,
    pub finished_at: Option<Timestamp>,
    /// Sau lúc này job dọn dẹp xoá file và dòng.
    pub expires_at: Option<Timestamp>,
}
