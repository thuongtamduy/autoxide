//! Bảng `content_translation_requests`: yêu cầu dịch một mục bằng AI, chạy bằng job.

use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Dòng của `content_translation_requests` (lớp `db` của kernel).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_translation_requests", scope = tenant)]
pub(crate) struct TranslationRequestRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub source_entry_id: Uuid,
    /// Revision của bản gốc được ghim lúc yêu cầu: sửa bản gốc sau đó không đổi bản dịch này.
    pub source_revision_id: Uuid,
    pub target_locale: String,
    /// Bản dịch đã có lúc yêu cầu (sẽ được cập nhật); `NULL`: tạo mới.
    pub target_entry_id: Option<Uuid>,
    /// `updated_at` của bản dịch lúc yêu cầu: khác lúc ghi thì có người đã sửa — không ghi đè.
    pub target_updated_at: Option<Timestamp>,
    /// `queued`, `running`, `succeeded`, `failed`.
    pub status: String,
    /// `<nguồn>:<ngôn ngữ>` khi đang chờ hay đang chạy, `NULL` khi xong: unique index chặn hai
    /// yêu cầu cùng lúc cho một cặp (hai `NULL` không trùng nhau trên cả SQLite và Postgres).
    pub active_key: Option<String>,
    /// Mã lỗi khi `failed`.
    pub error_code: Option<String>,
    /// Bản dịch đã tạo hay cập nhật khi `succeeded`.
    pub result_entry_id: Option<Uuid>,
    pub created_by: Option<Uuid>,
    pub created_by_api_key_id: Option<Uuid>,
    /// Bản chụp quyền của người yêu cầu (JSON của `PrincipalSnapshot`): job chạy bằng quyền hiện tại của họ giới hạn
    /// bởi nó. `NULL` (dòng có trước cột này): không chạy thay ai.
    pub principal: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
