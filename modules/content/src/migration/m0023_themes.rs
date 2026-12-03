//! Bộ giao diện của website (bước 67): `content_themes` giữ phần GHI ĐÈ
//! token của một nút cây tổ chức (gốc = cả khách). Một dòng mỗi (khách, nút). Token là JSON trong
//! `text` (chạy như nhau trên hai database).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0023_themes"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("content_themes")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::text("tokens"))
                .column(schema::uuid_null("updated_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_index(
            Index::unique("content_themes_org_unique")
                .on("content_themes", ["tenant_id", "org_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("content_themes");
    }
}
