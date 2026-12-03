//! Hàng đặt trước và giao nhiều lần: `orders_fulfillments`
//! (mỗi lần giao một dòng, khoá yêu cầu gửi `shipping`), thêm cột cho dòng đơn (đã chia hàng, đã huỷ,
//! ngày giao dời tới) và cho đơn (lúc người mua đồng ý điều kiện đặt trước). Mỗi `ALTER TABLE` một
//! cột: SQLite không nhận nhiều thay đổi trong một lệnh.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan, Table};

use super::index;

pub(crate) struct Migration;

/// (bảng, cột) thêm vào.
const ADDED: [(&str, &str); 4] = [
    ("orders_lines", "allocated_quantity"),
    ("orders_lines", "cancelled_quantity"),
    ("orders_lines", "preorder_delayed_to"),
    ("orders_orders", "preorder_accepted_at"),
];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0009_preorders"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("orders_fulfillments")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("order_id"))
                // Khoá gửi `shipping` (`fulfillment:<id>`): gửi lại không tạo vận đơn thứ hai.
                .column(schema::string_len("request_key", 100))
                // JSON: `[{line_id, quantity}]`.
                .column(schema::text("lines"))
                // `requested`, `shipping`, `delivered`, `failed`.
                .column(schema::string_len("status", 16))
                // Tiền COD hãng đã thu cho lần giao này (chống cộng hai lần khi event tới lại).
                .column(schema::big_integer_null("cod_collected_minor"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        let t = "orders_fulfillments";
        index(plan, t, "orders_fulfillments_key_unique", &["tenant_id", "request_key"], true);
        index(plan, t, "orders_fulfillments_order_idx", &["tenant_id", "order_id"], false);
        let columns = [
            schema::big_integer("allocated_quantity").default(0).to_owned(),
            schema::big_integer("cancelled_quantity").default(0).to_owned(),
            schema::date_null("preorder_delayed_to").to_owned(),
            schema::timestamp_with_time_zone_null("preorder_accepted_at").to_owned(),
        ];
        for ((table, _), column) in ADDED.into_iter().zip(columns) {
            plan.alter_table(Alter::table(table).add_column(column));
        }
    }

    fn down(&self, plan: &mut Plan) {
        for (table, column) in ADDED.into_iter().rev() {
            plan.alter_table(Alter::table(table).drop_column(column));
        }
        plan.drop_table("orders_fulfillments");
    }
}
