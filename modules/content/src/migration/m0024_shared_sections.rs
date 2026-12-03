//! Khu dùng chung nhiều trang (bước 67): một bố cục khối đặt vào nhiều
//! trang qua khối `content.shared_section {id}`; sửa khu là mọi trang đổi theo lúc đọc công khai.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0024_shared_sections"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("content_shared_sections")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("name", 120))
                // Bố cục khối JSON (`{"type": "layout", …}`), như thân `layout` của trang.
                .column(schema::text("layout"))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Danh sách theo khách sắp theo `id`.
        plan.create_index(
            Index::new("content_shared_sections_list_idx")
                .on("content_shared_sections", ["tenant_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("content_shared_sections");
    }
}
