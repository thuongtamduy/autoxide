//! Bảng yêu thích, vừa xem, nhắc giỏ bỏ dở và giới thiệu bạn của `customers` (bước 47 mục 5). Cột
//! giá mốc và mốc đã báo trên dòng yêu thích dành cho báo có hàng lại / giảm giá.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

const TABLES: [&str; 7] = [
    "customers_referrals",
    "customers_referral_codes",
    "customers_referral_rules",
    "customers_cart_reminders",
    "customers_reminder_rules",
    "customers_recent_views",
    "customers_wishlist_items",
];

fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str], unique: bool) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0007_engagement"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("customers_wishlist_items")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("profile_id"))
                .column(schema::uuid("product_id"))
                .column(schema::uuid_null("variant_id"))
                // `variant_id` hay `''` (cả sản phẩm): khoá chính không vướng NULL.
                .column(schema::string_len("variant_key", 36))
                .column(schema::timestamp_with_time_zone("added_at"))
                .column(schema::big_integer_null("baseline_price_minor"))
                .column(schema::string_len_null("baseline_currency", 3))
                .column(schema::timestamp_with_time_zone_null("baseline_at"))
                .column(schema::timestamp_with_time_zone_null("back_in_stock_alerted_at"))
                .column(schema::timestamp_with_time_zone_null("price_drop_alerted_at"))
                .primary_key(["tenant_id", "profile_id", "product_id", "variant_key"]),
        );
        index(
            plan,
            "customers_wishlist_items",
            "customers_wishlist_items_product",
            &["tenant_id", "product_id", "variant_key"],
            false,
        );
        plan.create_table(
            Table::new("customers_recent_views")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("profile_id"))
                .column(schema::uuid("product_id"))
                .column(schema::timestamp_with_time_zone("viewed_at"))
                .primary_key(["tenant_id", "profile_id", "product_id"]),
        );
        index(
            plan,
            "customers_recent_views",
            "customers_recent_views_at",
            &["tenant_id", "viewed_at"],
            false,
        );
        index(
            plan,
            "customers_recent_views",
            "customers_recent_views_profile",
            &["tenant_id", "profile_id", "viewed_at"],
            false,
        );
        plan.create_table(
            Table::new("customers_reminder_rules")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                // Các mốc trễ sau khi giỏ bị bỏ, phút, JSON (vd `[60, 1440]`).
                .column(schema::text("delays_minutes"))
                .column(schema::boolean("enabled"))
                .column(schema::timestamp_with_time_zone("effective_from"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(
            plan,
            "customers_reminder_rules",
            "customers_reminder_rules_from",
            &["tenant_id", "effective_from"],
            false,
        );
        plan.create_table(
            Table::new("customers_cart_reminders")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("cart_id"))
                .column(schema::uuid("profile_id"))
                .column(schema::uuid("user_id"))
                .column(schema::integer("step"))
                .column(schema::timestamp_with_time_zone("run_at"))
                // `scheduled/sent/cancelled/skipped_no_consent`.
                .column(schema::string_len("status", 24))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "customers_cart_reminders",
            "customers_cart_reminders_step",
            &["tenant_id", "cart_id", "step"],
            true,
        );
        index(
            plan,
            "customers_cart_reminders",
            "customers_cart_reminders_due",
            &["tenant_id", "status", "run_at"],
            false,
        );
        index(
            plan,
            "customers_cart_reminders",
            "customers_cart_reminders_user",
            &["tenant_id", "user_id", "status"],
            false,
        );
        plan.create_table(
            Table::new("customers_referral_rules")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::big_integer("referrer_points"))
                .column(schema::big_integer("referee_points"))
                .column(schema::uuid_null("referrer_promotion_id"))
                .column(schema::uuid_null("referee_promotion_id"))
                .column(schema::big_integer("min_first_order_minor"))
                .column(schema::string_len("currency", 3))
                .column(schema::timestamp_with_time_zone("effective_from"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(
            plan,
            "customers_referral_rules",
            "customers_referral_rules_from",
            &["tenant_id", "effective_from"],
            false,
        );
        plan.create_table(
            Table::new("customers_referral_codes")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("profile_id"))
                .column(schema::string_len("code", 16))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "profile_id"]),
        );
        index(
            plan,
            "customers_referral_codes",
            "customers_referral_codes_code",
            &["tenant_id", "code"],
            true,
        );
        plan.create_table(
            Table::new("customers_referrals")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("referrer_profile_id"))
                .column(schema::uuid("referee_profile_id"))
                // `pending/rewarded/rejected`.
                .column(schema::string_len("status", 16))
                .column(schema::string_len_null("reason", 64))
                .column(schema::uuid_null("qualifying_order_id"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "customers_referrals",
            "customers_referrals_referee",
            &["tenant_id", "referee_profile_id"],
            true,
        );
        index(
            plan,
            "customers_referrals",
            "customers_referrals_referrer",
            &["tenant_id", "referrer_profile_id", "id"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in TABLES {
            plan.drop_table(table);
        }
    }
}
