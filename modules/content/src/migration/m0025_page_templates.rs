//! Trang mẫu (bước 67): bố cục khối dựng sẵn theo ngành (khách cài từ bộ
//! mẫu đi kèm bản phát hành) hay trang của khách lưu lại thành mẫu. Tạo trang từ mẫu = chép bố cục.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0025_page_templates"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("content_page_templates")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                // `retail`, `fnb`, `services`, `events`, `recruiting` hay `other`.
                .column(schema::string_len("industry", 32))
                .column(schema::string_len("locale", 35))
                .column(schema::string_len("name", 120))
                .column(schema::string_len("description", 500))
                .column(schema::text("layout"))
                // Khoá trong bộ mẫu đi kèm bản phát hành, khi dòng do bộ đó cài.
                .column(schema::string_len_null("preset_key", 64))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        plan.create_index(
            Index::new("content_page_templates_list_idx")
                .on("content_page_templates", ["tenant_id", "industry", "id"]),
        );
        plan.create_index(
            Index::new("content_page_templates_tenant_id_idx")
                .on("content_page_templates", ["tenant_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("content_page_templates");
    }
}
