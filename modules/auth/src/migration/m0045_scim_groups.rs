//! Nhóm SCIM và luật ánh xạ nhóm → role ở nút (bước 66). Bảng cấp khách:
//! khoá chính `(tenant_id, id)`, không foreign key (xoá cùng nhóm / tài khoản trong transaction).
//!
//! - `auth_scim_groups`: nhóm hệ thống danh tính của khách đẩy sang.
//! - `auth_scim_group_members`: ai trong nhóm nào.
//! - `auth_scim_group_mappings`: nhóm X → role R ở nút N, khách tự cấu hình.
//! - `auth_scim_grants`: dòng membership (`auth_user_role.id`) do SCIM tạo — chỉ chúng bị SCIM gỡ,
//!   membership gán tay không bao giờ.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0045_scim_groups"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("auth_scim_groups")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::string_len("display_name", 255))
                // `displayName` viết thường: unique và lọc không phân biệt hoa thường.
                .column(schema::string_len("display_name_key", 255))
                .column(schema::string_len_null("external_id", 255))
                .column(schema::string_len_null("external_key", 255))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_index(
            Index::unique("auth_scim_groups_name_unique")
                .on("auth_scim_groups", ["tenant_id", "display_name_key"]),
        );
        plan.create_index(
            Index::unique("auth_scim_groups_external_id_unique")
                .on("auth_scim_groups", ["tenant_id", "external_id"]),
        );
        plan.create_table(
            Table::new("auth_scim_group_members")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::uuid("group_id"))
                .column(schema::uuid("user_id"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_index(
            Index::unique("auth_scim_group_members_unique")
                .on("auth_scim_group_members", ["tenant_id", "group_id", "user_id"]),
        );
        // Nhóm của một người (bản `User`, đồng bộ membership).
        plan.create_index(
            Index::new("auth_scim_group_members_user_idx")
                .on("auth_scim_group_members", ["tenant_id", "user_id"]),
        );
        plan.create_table(
            Table::new("auth_scim_group_mappings")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::uuid("group_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("role_id"))
                .column(schema::uuid("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_index(
            Index::unique("auth_scim_group_mappings_unique")
                .on("auth_scim_group_mappings", ["tenant_id", "group_id", "org_id", "role_id"]),
        );
        plan.create_table(
            Table::new("auth_scim_grants")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                // Dòng `auth_user_role` SCIM đã tạo: SCIM chỉ gỡ đúng dòng này. Dòng bị thay
                // (gán tay lại) thì dấu này hết hiệu lực.
                .column(schema::uuid("user_role_id"))
                .column(schema::uuid("user_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("role_id"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_index(
            Index::unique("auth_scim_grants_unique")
                .on("auth_scim_grants", ["tenant_id", "user_id", "org_id", "role_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in [
            "auth_scim_grants",
            "auth_scim_group_mappings",
            "auth_scim_group_members",
            "auth_scim_groups",
        ] {
            plan.drop_table(table);
        }
    }
}
