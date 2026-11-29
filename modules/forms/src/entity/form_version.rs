//! Bảng `forms_form_versions`: ảnh chụp danh sách trường mỗi khi trường đổi — bài gửi cũ luôn
//! đọc được với đúng nhãn lúc gửi.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "forms_form_versions", scope = tenant)]
pub(crate) struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: TenantKey,
    pub form_id: Uuid,
    pub version: i32,
    /// JSON: danh sách trường của phiên bản này.
    pub fields: String,
    pub created_at: Timestamp,
}
