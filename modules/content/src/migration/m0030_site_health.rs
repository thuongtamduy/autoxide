//! Kiểm tra sức khoẻ website (bước 67): kết quả lần kiểm gần nhất của mỗi website
//! (một dòng mỗi website), để hộp việc đếm và giao diện hiện.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0030_site_health"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("content_site_health")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                // JSON: danh sách phát hiện (loại, mục, đường dẫn, chi tiết, cách sửa).
                .column(schema::text("findings"))
                .column(schema::integer("findings_count"))
                .column(schema::uuid_null("checked_by"))
                .column(schema::timestamp_with_time_zone("checked_at")),
        );
        plan.create_index(
            Index::unique("content_site_health_org_unique")
                .on("content_site_health", ["tenant_id", "org_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("content_site_health");
    }
}
