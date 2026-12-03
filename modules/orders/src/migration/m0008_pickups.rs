//! Nhận tại cửa hàng (B-c7): `orders_pickups` — một dòng cho mỗi đơn nhận tại cửa hàng đã sẵn
//! sàng (mã nhận, hạn giữ hàng, ai đã nhận). Mọi index có `tenant_id` đứng đầu.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};

use super::index;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0008_pickups"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("orders_pickups")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("order_id"))
                // Cửa hàng giữ hàng chờ nhận.
                .column(schema::uuid("pickup_org_id"))
                // `ready`, `picked_up`, `expired`.
                .column(schema::string_len("status", 16))
                // Mã nhận 6 số người mua đọc ở quầy.
                .column(schema::string_len("code", 6))
                .column(schema::timestamp_with_time_zone("ready_at"))
                .column(schema::timestamp_with_time_zone("hold_until"))
                .column(schema::timestamp_with_time_zone_null("reminded_at"))
                .column(schema::timestamp_with_time_zone_null("handed_over_at"))
                // JSON: `{"by": "code"}` hay `{"by": "proxy", "name", "phone"}`.
                .column(schema::text_null("handed_over_to"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "order_id"]),
        );
        let t = "orders_pickups";
        index(plan, t, "orders_pickups_org_idx", &["tenant_id", "pickup_org_id", "status"], false);
        index(plan, t, "orders_pickups_due_idx", &["tenant_id", "status", "hold_until"], false);
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("orders_pickups");
    }
}
