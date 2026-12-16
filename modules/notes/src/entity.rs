//! Bảng `notes_note` (lớp `db` của kernel). Chỉ dùng trong module này.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Một ghi chú. `soft_delete`: xoá là đưa vào thùng rác (`deleted_at`, `deleted_by`); mọi truy vấn mặc định chỉ
/// thấy ghi chú còn sống, đọc thùng rác thì gọi `only_deleted()` (xem `autoxide_kernel::db::trash`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "notes_note", scope = tenant, soft_delete)]
pub(crate) struct Note {
    // UUIDv7 sinh trong ứng dụng, không để database tự tăng.
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu ghi chú: handle `tenant.db()` tự lọc theo cột này.
    pub tenant_id: TenantKey,
    /// Nút sở hữu ghi chú; nút gốc = ID của khách. Luôn có giá trị (cột NOT NULL).
    pub org_id: Uuid,
    pub owner_id: Uuid,
    pub title: String,
    /// `title` qua `search::fold` (viết thường, bỏ dấu), tính trong Rust mỗi lần ghi `title`: ô tìm `q` so trên cột
    /// này để SQLite và Postgres cho cùng kết quả (`LOWER` của SQLite chỉ hạ ASCII).
    pub title_folded: String,
    pub body: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Lúc ghi chú vào thùng rác; `None`: còn sống.
    pub deleted_at: Option<Timestamp>,
    /// Người đưa ghi chú vào thùng rác.
    pub deleted_by: Option<Uuid>,
}
