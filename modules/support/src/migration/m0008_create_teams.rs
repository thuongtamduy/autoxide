//! Nhóm nhân viên hỗ trợ của nút, thành viên (cờ "nhận việc", lần nhận cuối cho chia vòng) và quy
//! tắc tự phân công (bước 53 mục 2). Quy tắc là dữ liệu: theo loại / kênh của phiếu → nhóm.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};

use super::m0001_create_support::index;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0008_create_teams"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("support_teams")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("name", 100))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "support_teams",
            "support_teams_name_unique",
            &["tenant_id", "org_id", "name"],
            true,
        );
        plan.create_table(
            Table::new("support_team_members")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("team_id"))
                .column(schema::uuid("user_id"))
                .column(schema::boolean("accepting"))
                .column(schema::timestamp_with_time_zone_null("last_assigned_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "team_id", "user_id"]),
        );
        index(
            plan,
            "support_team_members",
            "support_team_members_user_idx",
            &["tenant_id", "user_id"],
            false,
        );
        plan.create_table(
            Table::new("support_routing_rules")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                // Điều kiện khớp: loại và kênh của phiếu (NULL: mọi giá trị).
                .column(schema::string_len_null("category", 64))
                .column(schema::string_len_null("channel", 32))
                .column(schema::uuid("team_id"))
                .column(schema::integer("position"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(
            plan,
            "support_routing_rules",
            "support_routing_rules_org_idx",
            &["tenant_id", "org_id", "position"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in ["support_routing_rules", "support_team_members", "support_teams"] {
            plan.drop_table(table);
        }
    }
}
