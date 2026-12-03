//! Khách duyệt từng lần khi nhân sự nền tảng xin vào dữ liệu (bước 54 P12):
//!
//! - `auth_support_policy` (database của khách): chế độ `disabled` / `per_request` / `standing`; thiếu dòng là
//!   `per_request`.
//! - `auth_support_requests` (database nền tảng): yêu cầu vào, chờ khách duyệt qua yêu cầu duyệt của kernel.
//! - `auth_support_grant`: phạm vi (`read` / `write`), yêu cầu đã duyệt sinh ra nó (`request_id`, unique), giữ kín
//!   với khách (`withhold_notice`, chỉ `legal_request`).

use autoxide_kernel::migration::{Alter, Index, Plan, Table, schema};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0054_support_requests"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("auth_support_policy")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("mode", 16))
                .column(schema::uuid_null("updated_by"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_index(
            Index::unique("auth_support_policy_tenant_unique")
                .on("auth_support_policy", ["tenant_id"]),
        );
        plan.create_table(
            Table::new("auth_support_requests")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("target_tenant_id"))
                .column(schema::uuid("staff_user_id"))
                .column(schema::uuid("role_id"))
                .column(schema::string_len("scope", 8))
                .column(schema::integer("hours"))
                .column(schema::string_len("reason", 500))
                .column(schema::string_len_null("ticket_reference", 64))
                .column(schema::string_len("status", 16))
                .column(schema::uuid_null("approval_id"))
                .column(schema::uuid_null("decided_by"))
                .column(schema::string_len_null("reject_reason", 500))
                .column(schema::uuid_null("grant_id"))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::text("permissions")),
        );
        plan.create_index(
            Index::new("auth_support_requests_target_idx")
                .on("auth_support_requests", ["tenant_id", "target_tenant_id", "id"]),
        );
        plan.create_index(
            Index::new("auth_support_requests_sweep_idx")
                .on("auth_support_requests", ["status", "expires_at"]),
        );
        plan.create_index(
            Index::new("auth_support_requests_status_idx")
                .on("auth_support_requests", ["tenant_id", "status", "id"]),
        );
        plan.alter_table(
            Alter::table("auth_support_grant")
                .add_column(schema::string_len("scope", 8).default("write")),
        );
        plan.alter_table(
            Alter::table("auth_support_grant").add_column(schema::uuid_null("request_id")),
        );
        plan.alter_table(
            Alter::table("auth_support_grant")
                .add_column(schema::boolean("withhold_notice").default(false)),
        );
        plan.alter_table(
            Alter::table("auth_support_grant")
                // Dòng cũ coi như đã ghi: lượt quét đầu không bắn event hết hạn cho mọi lần cấp cũ.
                .add_column(schema::boolean("expiry_recorded").default(true)),
        );
        plan.alter_table(
            Alter::table("auth_support_grant").add_column(schema::text_null("permissions")),
        );
        plan.create_index(
            Index::new("auth_support_grant_expiry_sweep_idx")
                .on("auth_support_grant", ["expiry_recorded", "expires_at"]),
        );
        // Nhận lại event duyệt không tạo lần cấp thứ hai.
        plan.create_index(
            Index::unique("auth_support_grant_request_unique")
                .on("auth_support_grant", ["tenant_id", "request_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("auth_support_grant_request_unique", "auth_support_grant");
        plan.drop_index("auth_support_grant_expiry_sweep_idx", "auth_support_grant");
        plan.alter_table(Alter::table("auth_support_grant").drop_column("permissions"));
        plan.alter_table(Alter::table("auth_support_grant").drop_column("expiry_recorded"));
        plan.alter_table(Alter::table("auth_support_grant").drop_column("withhold_notice"));
        plan.alter_table(Alter::table("auth_support_grant").drop_column("request_id"));
        plan.alter_table(Alter::table("auth_support_grant").drop_column("scope"));
        plan.drop_table("auth_support_requests");
        plan.drop_table("auth_support_policy");
    }
}
