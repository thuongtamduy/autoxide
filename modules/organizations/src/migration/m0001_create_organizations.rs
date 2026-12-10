//! The one migration of module `organizations`: its tables in their current shape.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};
use autoxide_kernel::unstable::search::{create_text_index, drop_text_index};

const MODULE: &str = "organizations";

/// Helper tables the kernel defines and this module owns.
const HELPERS: &[HelperTable] = &[HelperTable::Events];

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_organizations"
    }

    fn up(&self, plan: &mut Plan) {
        create_tables(plan);
        helper_tables(plan, MODULE, HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, MODULE, HELPERS);
        drop_text_index(plan, "organizations_unit", "search_text");
        drop_text_index(plan, "organizations_group", "search_text");
        for table in [
            "organizations_unit_type",
            "organizations_unit",
            "organizations_setting",
            "organizations_profile",
            "organizations_group_member",
            "organizations_group",
        ] {
            plan.drop_table(table);
        }
    }
}

fn create_tables(plan: &mut Plan) {
    plan.create_table(
        Table::new("organizations_group")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("id"))
            .column(schema::string_len("name", 200))
            .column(schema::string_len("name_folded", 200))
            .column(schema::string("search_text"))
            .column(schema::string_len_null("description", 1000))
            .column(schema::uuid_null("created_by"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .primary_key(["tenant_id", "id"]),
    );
    plan.create_index(
        Index::unique("organizations_group_name_unique")
            .on("organizations_group", ["tenant_id", "name_folded"]),
    );
    // Tìm toàn văn (`search_text`, dạng `search::word_key`): chỉ mục "chứa" của kernel.
    create_text_index(plan, "organizations_group", "search_text");
    plan.create_table(
        Table::new("organizations_group_member")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("group_id"))
            .column(schema::uuid("org_id"))
            .column(schema::uuid_null("added_by"))
            .column(schema::timestamp_with_time_zone("added_at"))
            .primary_key(["tenant_id", "group_id", "org_id"]),
    );
    plan.create_index(
        Index::new("organizations_group_member_org_idx")
            .on("organizations_group_member", ["tenant_id", "org_id"]),
    );
    plan.create_table(
        Table::new("organizations_profile")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("org_id"))
            .column(schema::boolean("public").default(false))
            .column(schema::integer("position").default(0))
            .column(schema::string_len_null("display_name", 200))
            .column(schema::string_len_null("address_country", 2))
            .column(schema::string_len_null("address_province_code", 10))
            .column(schema::string_len_null("address_province_name", 200))
            .column(schema::string_len_null("address_commune_code", 10))
            .column(schema::string_len_null("address_commune_name", 200))
            .column(schema::string_len_null("address_line", 300))
            // JSON đã kiểm.
            .column(schema::text("opening_hours"))
            .column(schema::text("special_days"))
            .column(schema::boolean("pickup").default(false))
            .column(schema::uuid_null("cover_media_id"))
            .column(schema::uuid_null("updated_by"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .primary_key(["tenant_id", "org_id"]),
    );
    plan.create_index(
        Index::new("organizations_profile_public_page_idx")
            .on("organizations_profile", ["tenant_id", "public", "position", "org_id"]),
    );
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
    plan.create_table(
        Table::new("organizations_unit")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid_null("parent_id"))
            .column(schema::string_len("unit_type", 32))
            .column(schema::string_len("name", 200))
            .column(schema::string("search_text"))
            .column(schema::string_len_null("code", 64))
            .column(schema::string_len("status", 16))
            .column(schema::string_len_null("status_reason", 500))
            .column(schema::uuid_null("created_by"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    plan.create_index(
        Index::unique("organizations_unit_code_unique")
            .on("organizations_unit", ["tenant_id", "code"]),
    );
    plan.create_index(
        Index::new("organizations_unit_list_idx").on("organizations_unit", ["tenant_id", "id"]),
    );
    // Tìm toàn văn theo tên và mã (`search_text`, dạng `search::word_key`): chỉ mục "chứa" của kernel thay index
    // B-tree trên tên (B-tree không phục vụ được "chứa").
    create_text_index(plan, "organizations_unit", "search_text");
    plan.create_index(
        Index::new("organizations_unit_parent_idx")
            .on("organizations_unit", ["tenant_id", "parent_id", "id"]),
    );
    plan.create_index(
        Index::new("organizations_unit_status_idx")
            .on("organizations_unit", ["tenant_id", "status", "id"]),
    );
    plan.create_index(
        Index::new("organizations_unit_type_idx")
            .on("organizations_unit", ["tenant_id", "unit_type", "id"]),
    );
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
}
