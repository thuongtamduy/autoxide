//! Đầu trang và chân trang của website (bước 67): mỗi khu là một bố cục
//! khối theo (website, khu, ngôn ngữ, ô chủ đề). `variant_slot` là `base` hay ID bản chủ đề dạng chữ —
//! không dùng NULL vì unique coi NULL là khác nhau trên cả hai database. Sửa vào `draft_layout`, đăng
//! mới thành `layout` công khai (đầu trang hiện trên mọi trang nên không đăng thẳng).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0027_site_regions"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("content_site_regions")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                // `header` hay `footer`.
                .column(schema::string_len("region", 8))
                .column(schema::string_len("locale", 35))
                .column(schema::string_len("variant_slot", 36))
                .column(schema::text_null("layout"))
                .column(schema::text_null("draft_layout"))
                .column(schema::timestamp_with_time_zone_null("published_at"))
                .column(schema::uuid_null("updated_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_index(Index::unique("content_site_regions_unique").on(
            "content_site_regions",
            ["tenant_id", "org_id", "region", "locale", "variant_slot"],
        ));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("content_site_regions");
    }
}
