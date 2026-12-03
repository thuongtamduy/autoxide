//! Bảng của phần mua trong ứng dụng qua App Store / Google Play (bước 69 P4).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str], unique: bool) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0015_create_store"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("plans_store_product")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("store", 16))
                .column(schema::string_len("product_id", 200))
                .column(schema::uuid("plan_id"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "plans_store_product",
            "plans_store_product_unique",
            &["store", "product_id"],
            true,
        );
        plan.create_table(
            Table::new("plans_store_purchase")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("store", 16))
                .column(schema::string_len("original_transaction_id", 200))
                .column(schema::string_len("transaction_id", 200))
                .column(schema::string_len("product_id", 200))
                .column(schema::string_len("state", 16))
                .column(schema::timestamp_with_time_zone_null("expires_at"))
                .column(schema::boolean("sandbox"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "plans_store_purchase",
            "plans_store_purchase_unique",
            &["store", "original_transaction_id"],
            true,
        );
        index(
            plan,
            "plans_store_purchase",
            "plans_store_purchase_tenant_idx",
            &["tenant_id", "state"],
            false,
        );
        plan.create_table(
            Table::new("plans_store_notification")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("store", 16))
                .column(schema::string_len("notification_id", 200))
                .column(schema::timestamp_with_time_zone("received_at")),
        );
        index(
            plan,
            "plans_store_notification",
            "plans_store_notification_unique",
            &["store", "notification_id"],
            true,
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in crate::store::TABLES.iter().rev() {
            plan.drop_table(*table);
        }
    }
}
