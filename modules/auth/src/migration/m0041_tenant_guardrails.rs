//! Rào quyền tối đa cho khách con (bước 54 P4): bảng ở database nền tảng, một dòng mỗi cặp (khách
//! bị rào, khách đặt rào). Bảng rất nhỏ (vài dòng mỗi khách con): đọc theo khách đặt rào (danh
//! sách, xoá khi khách bị xoá) không cần index riêng.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0041_tenant_guardrails"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("auth_tenant_guardrails")
                .if_not_exists()
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("set_by_tenant_id"))
                .column(schema::text("max_permissions"))
                .column(schema::uuid("updated_by"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_index(
            Index::unique("auth_tenant_guardrails_pair_idx")
                .on("auth_tenant_guardrails", ["tenant_id", "set_by_tenant_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("auth_tenant_guardrails");
    }
}
