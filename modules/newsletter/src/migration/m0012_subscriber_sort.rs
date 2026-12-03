//! Sắp danh sách người đăng ký theo email hay trạng thái (`sort=`, đề bài giao diện W-058):
//! - email so sánh theo byte trên cả hai database: SQLite mặc định đã vậy (`BINARY`); Postgres cần
//!   `COLLATE "C"`, không thì sắp theo locale của máy chủ (vd bỏ qua dấu `.`, `_`) và hai database
//!   cho hai thứ tự. Phép so bằng (unique, tìm) không đổi: cả hai collation đều tất định.
//! - index `(tenant_id, status, id)` cho `sort=status`; `sort=email` dùng index unique
//!   `(tenant_id, email)` có sẵn.

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::migration::{Index, Plan};

pub(crate) struct Migration;

const STATUS_INDEX: &str = "newsletter_subscribers_status_idx";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0012_subscriber_sort"
    }

    fn up(&self, plan: &mut Plan) {
        plan.sql_for(
            DatabaseBackend::Postgres,
            "ALTER TABLE newsletter_subscribers \
             ALTER COLUMN email TYPE VARCHAR(320) COLLATE \"C\"",
        );
        plan.create_index(
            Index::new(STATUS_INDEX).on("newsletter_subscribers", ["tenant_id", "status", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(STATUS_INDEX, "newsletter_subscribers");
        plan.sql_for(
            DatabaseBackend::Postgres,
            "ALTER TABLE newsletter_subscribers \
             ALTER COLUMN email TYPE VARCHAR(320) COLLATE \"default\"",
        );
    }
}
