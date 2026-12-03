//! Khoá sửa trang (bước 67): `content_edit_locks` giữ ai đang sửa một mục tới khi nào. Một
//! dòng mỗi mục — khoá chính `(tenant_id, entry_id)`; chiếm bằng `INSERT … ON CONFLICT DO UPDATE …
//! WHERE` (hết hạn hay của chính người đó), cú pháp chạy như nhau trên SQLite và Postgres. Khoá chỉ
//! để báo: `If-Match` vẫn là chốt cuối khi ghi.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0022_edit_locks"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("content_edit_locks")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("entry_id"))
                .column(schema::uuid("user_id"))
                // API key đang giữ khoá, khi người gọi dùng API key (agent khác người dùng).
                .column(schema::uuid_null("api_key_id"))
                .column(schema::timestamp_with_time_zone("acquired_at"))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .primary_key(["tenant_id", "entry_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("content_edit_locks");
    }
}
