//! Bảng `content_tree_locks`: một dòng mỗi ngôn ngữ; mọi thay đổi cây trang của ngôn ngữ đó
//! cập nhật dòng này trước, nên chạy lần lượt.

/// Dòng của `content_tree_locks` (lớp `db` của kernel).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_tree_locks", scope = tenant)]
pub(crate) struct TreeLockRow {
    /// Khách sở hữu dòng (bước 33), cột đầu của khoá chính.
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub locale: String,
    pub version: i64,
}
