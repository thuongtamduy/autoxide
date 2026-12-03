//! Báo khi sản phẩm yêu thích có hàng lại hay giảm giá (bước 47): người mua tự bật, hàng đợi, lô đã gửi. Cột giá mốc / mốc đã báo
//! nằm sẵn trên `customers_wishlist_items` (m0007).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

const TABLES: [&str; 3] = [
    "customers_wishlist_alert_batches",
    "customers_wishlist_alert_queue",
    "customers_wishlist_alert_settings",
];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0011_wishlist_alerts"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("customers_wishlist_alert_settings")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("profile_id"))
                .column(schema::uuid("user_id"))
                .column(schema::boolean("back_in_stock"))
                .column(schema::boolean("price_drop"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "profile_id"]),
        );
        plan.create_table(
            Table::new("customers_wishlist_alert_queue")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("profile_id"))
                .column(schema::uuid("product_id"))
                .column(schema::string_len("variant_key", 36))
                // `back_in_stock` / `price_drop`.
                .column(schema::string_len("kind", 16))
                // Biến thể vừa có hàng (dòng theo sản phẩm); giá lúc xếp hàng (giảm giá).
                .column(schema::uuid_null("variant_id"))
                .column(schema::big_integer_null("price_minor"))
                .column(schema::string_len_null("currency", 3))
                .column(schema::timestamp_with_time_zone("queued_at"))
                .primary_key(["tenant_id", "profile_id", "product_id", "variant_key", "kind"]),
        );
        plan.create_index(
            Index::new("customers_wishlist_alert_queue_at")
                .on("customers_wishlist_alert_queue", ["tenant_id", "queued_at"]),
        );
        plan.create_table(
            Table::new("customers_wishlist_alert_batches")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("profile_id"))
                .column(schema::uuid("user_id"))
                // Ngày theo giờ của khách (`YYYY-MM-DD`): trần tin mỗi ngày.
                .column(schema::string_len("local_day", 10))
                .column(schema::text("items"))
                // `pending` / `sent`.
                .column(schema::string_len("status", 16))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone_null("sent_at")),
        );
        plan.create_index(
            Index::new("customers_wishlist_alert_batches_day")
                .on("customers_wishlist_alert_batches", ["tenant_id", "profile_id", "local_day"]),
        );
        plan.create_index(
            Index::new("customers_wishlist_alert_batches_status")
                .on("customers_wishlist_alert_batches", ["tenant_id", "status"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in TABLES {
            plan.drop_table(table);
        }
    }
}
