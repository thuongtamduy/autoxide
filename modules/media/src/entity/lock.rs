//! Bảng `media_lock`: mỗi khách một dòng `folder_tree`, cập nhật đầu mỗi lệnh chuyển thư mục để
//! các lệnh đó (của cùng khách) chạy lần lượt (D-086). Khách mặc định có dòng từ migration
//! `m0001`; khách khác có dòng khi lần đầu chuyển thư mục.

use autoxide_kernel::db::{Record, TenantKey};

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "media_lock", scope = tenant)]
pub(crate) struct Model {
    /// Khách sở hữu dòng (bước 33), cột đầu của khoá chính.
    pub tenant_id: TenantKey,
    pub name: String,
    pub counter: i64,
}
