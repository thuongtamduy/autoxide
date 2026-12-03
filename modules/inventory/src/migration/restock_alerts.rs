//! Bảng đăng ký báo khi có hàng lại (bước 42 mục 9).

use autoxide_kernel::migration::Plan;
use autoxide_kernel::migration::prelude::*;

use crate::migration::{drop_all, index, table};

pub(crate) struct CreateRestockAlerts;

impl autoxide_kernel::migration::Migration for CreateRestockAlerts {
    fn name(&self) -> &'static str {
        "m0012_create_restock_alerts"
    }

    fn up(&self, plan: &mut Plan) {
        let mut alerts = table("inventory_restock_alerts");
        alerts = alerts
            .column(schema::uuid("variant_id"))
            .column(schema::uuid("store_key"))
            .column(schema::string_len("contact_kind", 10))
            .column(schema::string_len("contact", 320))
            .column(schema::uuid_null("user_id"))
            .column(schema::string_len("status", 20))
            .column(schema::string_len_null("token_hash", 64))
            .column(schema::text("consent"))
            .column(schema::string_len_null("locale", 10))
            .column(schema::boolean("armed"))
            .column(schema::big_integer("sent_count"))
            .column(schema::timestamp_with_time_zone_null("confirmed_at"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(alerts);
        let name = "inventory_restock_alerts";
        index(
            plan,
            name,
            "inventory_restock_alerts_key",
            &["tenant_id", "variant_id", "store_key", "contact_kind", "contact"],
            true,
        );
        index(
            plan,
            name,
            "inventory_restock_alerts_user_idx",
            &["tenant_id", "user_id", "variant_id"],
            false,
        );
        index(
            plan,
            name,
            "inventory_restock_alerts_token_idx",
            &["tenant_id", "token_hash"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        drop_all(plan, &["inventory_restock_alerts"]);
    }
}
