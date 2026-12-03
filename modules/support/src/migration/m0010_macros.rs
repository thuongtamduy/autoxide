//! Câu trả lời mẫu (macro) theo nút, kế thừa xuống nhánh (bước 53 mục 4); cột duyệt cho trả lời
//! tự động dùng ở mục 6.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};

use super::m0001_create_support::index;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0010_macros"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("support_macros")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("name", 100))
                // JSON: nội dung theo ngôn ngữ; cách hỏi mẫu theo ngôn ngữ.
                .column(schema::text("bodies"))
                .column(schema::boolean("auto_reply"))
                .column(schema::text("questions"))
                .column(schema::uuid_null("approved_by"))
                .column(schema::timestamp_with_time_zone_null("approved_at"))
                // Ngày phải rà lại (`YYYY-MM-DD`), quá ngày thì thôi trả lời tự động.
                .column(schema::string_len_null("review_due_on", 10))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(plan, "support_macros", "support_macros_org_idx", &["tenant_id", "org_id"], false);
        index(
            plan,
            "support_macros",
            "support_macros_auto_idx",
            &["tenant_id", "org_id", "auto_reply"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("support_macros");
    }
}
