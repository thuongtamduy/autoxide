//! Chính sách hỗ trợ theo nút (bước 53 mục 3) và phút làm việc đã chờ người mua của phiếu.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0009_policies"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("support_policies")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                // Toàn bộ chính sách là một văn bản JSON (kiểm bằng kiểu `Policy` lúc ghi).
                .column(schema::text("body"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "org_id"]),
        );
        plan.alter_table(
            Alter::table("support_tickets")
                .add_column(schema::big_integer("sla_paused_minutes").default(0)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("support_tickets").drop_column("sla_paused_minutes"));
        plan.drop_table("support_policies");
    }
}
