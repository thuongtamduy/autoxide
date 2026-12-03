//! Bảng nút và loại nút. Cấp khách hàng: `tenant_id` đứng đầu mọi khoá và index.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

fn index(
    plan: &mut Plan,
    table: &'static str,
    name: &'static str,
    columns: &[&'static str],
    unique: bool,
) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_units"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("organizations_unit_type")
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("code", 32))
                .column(schema::string_len("name", 100))
                .column(schema::text("description"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "code"]),
        );
        plan.create_table(
            Table::new("organizations_unit")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid_null("parent_id"))
                .column(schema::string_len("unit_type", 32))
                .column(schema::string_len("name", 200))
                .column(schema::string_len("name_folded", 200))
                .column(schema::string_len_null("code", 64))
                .column(schema::string_len("status", 16))
                .column(schema::string_len_null("status_reason", 500))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Hai NULL khác nhau trên cả hai database: nhiều nút không mã cùng tồn tại được.
        index(
            plan,
            "organizations_unit",
            "organizations_unit_code_unique",
            &["tenant_id", "code"],
            true,
        );
        index(
            plan,
            "organizations_unit",
            "organizations_unit_list_idx",
            &["tenant_id", "id"],
            false,
        );
        index(
            plan,
            "organizations_unit",
            "organizations_unit_parent_idx",
            &["tenant_id", "parent_id", "id"],
            false,
        );
        index(
            plan,
            "organizations_unit",
            "organizations_unit_status_idx",
            &["tenant_id", "status", "id"],
            false,
        );
        index(
            plan,
            "organizations_unit",
            "organizations_unit_type_idx",
            &["tenant_id", "unit_type", "id"],
            false,
        );
        index(
            plan,
            "organizations_unit",
            "organizations_unit_name_idx",
            &["tenant_id", "name_folded"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("organizations_unit");
        plan.drop_table("organizations_unit_type");
    }
}
