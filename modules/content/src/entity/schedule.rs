//! Bảng `content_schedules`: lịch đăng / gỡ một mục.

use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Dòng của `content_schedules` (lớp `db` của kernel).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_schedules", scope = tenant)]
pub(crate) struct ScheduleRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub entry_id: Uuid,
    /// `publish` hoặc `unpublish`.
    pub action: String,
    /// Revision được ghim (lịch đăng).
    pub revision_id: Option<Uuid>,
    pub run_at: Timestamp,
    /// `scheduled`, `running`, `succeeded`, `failed`, `canceled`.
    pub status: String,
    pub error_code: Option<String>,
    pub created_by: Option<Uuid>,
    /// Người xác nhận đã duyệt nội dung do AI tạo lúc đặt lịch; dùng khi lịch chạy.
    pub ai_reviewed_by: Option<Uuid>,
    /// Bản chụp quyền của người đặt (JSON của `PrincipalSnapshot`): lịch chạy bằng quyền lúc chạy của họ giới hạn bởi
    /// nó. `NULL` (dòng có trước cột này, hay người đặt đã bị xoá): lịch không chạy.
    pub principal: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
