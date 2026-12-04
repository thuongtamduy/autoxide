//! Quyền vào hỗ trợ của nhân sự nền tảng (bước 34 mục 13): lần cấp có thời hạn, giữ ở
//! database của khách nền tảng (`tenant_id` = khách nền tảng, `target_tenant_id` = khách được vào).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0034_support_grants"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("auth_support_grant")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::uuid("target_tenant_id"))
                .column(schema::uuid("staff_user_id"))
                .column(schema::uuid("role_id"))
                .column(schema::string_len("basis", 16))
                .column(schema::string_len("reason", 500))
                .column(schema::string_len_null("legal_reference", 200))
                .column(schema::uuid_null("granted_by"))
                .column(schema::timestamp_with_time_zone("starts_at"))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .column(schema::timestamp_with_time_zone_null("first_used_at"))
                .column(schema::timestamp_with_time_zone_null("revoked_at"))
                .column(schema::uuid_null("revoked_by"))
                .column(schema::boolean("revoked_by_tenant").default(false))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "id"]),
        );
        for (name, columns) in [
            ("auth_support_grant_staff_idx", ["tenant_id", "staff_user_id", "expires_at"]),
            ("auth_support_grant_target_idx", ["tenant_id", "target_tenant_id", "id"]),
        ] {
            plan.create_index((Index::new(name)).on("auth_support_grant", columns));
        }
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("auth_support_grant");
    }
}
