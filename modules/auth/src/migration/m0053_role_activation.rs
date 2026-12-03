//! Nâng quyền đúng lúc và tài khoản khẩn cấp (bước 54 P6):
//!
//! - `auth_user_role.eligible`: membership "đủ điều kiện" — chỉ có hiệu lực trong một lần kích hoạt còn hạn.
//! - `auth_role_activation_rules`: role nào kích hoạt được, tối đa bao lâu, có cần duyệt không.
//! - `auth_role_activations`: mỗi lần kích hoạt (lý do, thời lượng, trạng thái, yêu cầu duyệt).
//! - `auth_emergency_accounts`: tài khoản khẩn cấp (break-glass); mỗi lần đăng nhập ghi event.

use autoxide_kernel::migration::{Alter, Index, Plan, Table, schema};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0053_role_activation"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("auth_user_role").add_column(schema::boolean("eligible").default(false)),
        );
        plan.create_table(
            Table::new("auth_role_activation_rules")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("role_id"))
                .column(schema::integer("max_minutes"))
                .column(schema::boolean("requires_approval"))
                .column(schema::uuid_null("updated_by"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_index(
            Index::unique("auth_role_activation_rules_role_unique")
                .on("auth_role_activation_rules", ["tenant_id", "role_id"]),
        );
        plan.create_table(
            Table::new("auth_role_activations")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("user_id"))
                .column(schema::uuid("role_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("reason", 500))
                .column(schema::integer("minutes"))
                .column(schema::string_len("status", 16))
                .column(schema::uuid_null("approval_id"))
                .column(schema::uuid_null("decided_by"))
                .column(schema::timestamp_with_time_zone_null("starts_at"))
                .column(schema::timestamp_with_time_zone_null("expires_at"))
                .column(schema::timestamp_with_time_zone_null("ended_at"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        // Đường nóng (nạp quyền): lần kích hoạt đang có hiệu lực của một người.
        plan.create_index(
            Index::new("auth_role_activations_user_idx")
                .on("auth_role_activations", ["tenant_id", "user_id", "status", "id"]),
        );
        // Danh sách của quản trị (keyset theo id) và job quét hết hạn.
        plan.create_index(
            Index::new("auth_role_activations_list_idx")
                .on("auth_role_activations", ["tenant_id", "id"]),
        );
        plan.create_index(
            Index::new("auth_role_activations_sweep_idx")
                .on("auth_role_activations", ["status", "expires_at"]),
        );
        plan.create_table(
            Table::new("auth_emergency_accounts")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("user_id"))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        plan.create_index(
            Index::unique("auth_emergency_accounts_user_unique")
                .on("auth_emergency_accounts", ["tenant_id", "user_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("auth_emergency_accounts")
            .drop_table("auth_role_activations")
            .drop_table("auth_role_activation_rules")
            .alter_table(Alter::table("auth_user_role").drop_column("eligible"));
    }
}
