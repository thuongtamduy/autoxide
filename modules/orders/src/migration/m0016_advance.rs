//! Trả trước một phần cho hàng đặt trước: kế hoạch trả trước của đơn (`orders_advance_plans`,
//! điều kiện đã công bố chụp lúc đặt) và phần trả trước, mốc chốt của từng dòng đặt trước. Mọi index có
//! `tenant_id` đứng đầu.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan, Table};

use super::index;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0016_advance"
    }

    fn up(&self, plan: &mut Plan) {
        // SQLite chỉ thêm được một cột mỗi câu `ALTER TABLE`.
        plan.alter_table(
            Alter::table("orders_lines").add_column(schema::big_integer_null("advance_minor")),
        );
        plan.alter_table(
            Alter::table("orders_lines")
                .add_column(schema::timestamp_with_time_zone_null("preorder_commit_at")),
        );
        plan.create_table(
            Table::new("orders_advance_plans")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("order_id"))
                .column(schema::string_len("currency", 3))
                .column(schema::big_integer("advance_minor"))
                .column(schema::big_integer("upfront_minor"))
                .column(schema::big_integer("balance_minor"))
                // `payment_link` (cách duy nhất hiện có).
                .column(schema::string_len("balance_method", 16))
                .column(schema::text("terms"))
                .column(schema::string_len("terms_sha256", 64))
                // `awaiting_advance`, `advance_paid`, `balance_requested`, `balance_paid`,
                // `balance_overdue`, `cancelled`.
                .column(schema::string_len("status", 24))
                .column(schema::integer("balance_attempt").default(0))
                .column(schema::timestamp_with_time_zone_null("balance_requested_at"))
                .column(schema::timestamp_with_time_zone_null("balance_due_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "order_id"]),
        );
        index(
            plan,
            "orders_advance_plans",
            "orders_advance_plans_due_idx",
            &["tenant_id", "status", "balance_due_at"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("orders_advance_plans");
        plan.alter_table(Alter::table("orders_lines").drop_column("preorder_commit_at"));
        plan.alter_table(Alter::table("orders_lines").drop_column("advance_minor"));
    }
}
