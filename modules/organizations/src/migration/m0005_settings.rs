//! Cài đặt kế thừa theo cây (bước 34 mục 4): giá trị một nút đặt cho một cài đặt do module khai
//! (`Manifest::org_settings`). Nút không đặt dùng giá trị của nút cấp trên gần nhất.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0005_settings"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("organizations_setting")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("key", 100))
                // JSON đã kiểm bằng bộ kiểm của cài đặt.
                .column(schema::text("value"))
                .column(schema::uuid_null("updated_by"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "org_id", "key"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("organizations_setting");
    }
}
