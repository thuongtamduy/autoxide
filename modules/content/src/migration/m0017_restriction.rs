//! Cột `restricted_at` của `content_entries` và `content_published` (bước 37): mục bị ẩn tạm
//! vì vụ việc (báo vi phạm sở hữu trí tuệ, hàng giả…) — `content` nghe event
//! `compliance.target_restricted` / `compliance.target_restored` (hợp đồng
//! `autoxide_kernel::unstable::moderation`); trang công khai trả 451, sitemap / feed / tìm kiếm bỏ qua. Cột ở
//! cả bản nháp để đăng lại vẫn giữ ẩn. Dòng có sẵn: `NULL` (không ẩn).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

const TABLES: [&str; 2] = ["content_entries", "content_published"];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0017_restriction"
    }

    fn up(&self, plan: &mut Plan) {
        for table in TABLES {
            plan.alter_table(
                Alter::table(table)
                    .add_column(schema::timestamp_with_time_zone_null("restricted_at")),
            );
        }
    }

    fn down(&self, plan: &mut Plan) {
        for table in TABLES.iter().rev() {
            plan.alter_table(Alter::table(*table).drop_column("restricted_at"));
        }
    }
}
