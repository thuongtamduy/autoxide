//! Giỏ hàng (`orders_carts`) và dòng giỏ (`orders_cart_lines`). Mọi index có `tenant_id` đứng đầu;
//! không foreign key sang bảng của module khác — chỉ giữ ID.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};

use super::index;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0005_carts"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("orders_carts")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                // Nút bán (cửa hàng / gian hàng).
                .column(schema::uuid("org_id"))
                .column(schema::uuid_null("buyer_user_id"))
                // Vãng lai: SHA-256 (hex) của `Cart-Token`; token thô không bao giờ lưu.
                .column(schema::string_len_null("token_hash", 64))
                .column(schema::string_len("currency", 3))
                .column(schema::string_len("locale", 16))
                // JSON: coupon (`codes`), voucher trong ví (`voucher_ids`), quà đã chọn.
                .column(schema::text("codes"))
                .column(schema::text("voucher_ids"))
                .column(schema::text("gift_selections"))
                // JSON: `{"address_id"}` hay `{"address", "recipient_name", "phone"}`.
                .column(schema::text_null("ship_to"))
                .column(schema::string_len_null("shipping_option", 200))
                .column(schema::string_len_null("payment_method", 32))
                .column(schema::text_null("attribution"))
                .column(schema::string_len("status", 16))
                .column(schema::uuid_null("merged_into"))
                // `<org_id>:<buyer_user_id>` khi giỏ `active` của người mua, NULL khi không:
                // unique trên cột NULL thay cho index một phần (đặc tả 45 "Unique có NULL").
                .column(schema::string_len_null("active_buyer_key", 80))
                .column(schema::timestamp_with_time_zone_null("abandoned_notified_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .column(schema::timestamp_with_time_zone("expires_at")),
        );
        let t = "orders_carts";
        index(plan, t, "orders_carts_buyer_unique", &["tenant_id", "active_buyer_key"], true);
        index(plan, t, "orders_carts_token_idx", &["tenant_id", "token_hash"], false);
        index(plan, t, "orders_carts_status_idx", &["tenant_id", "status", "updated_at"], false);
        index(plan, t, "orders_carts_buyer_idx", &["tenant_id", "buyer_user_id"], false);
        index(plan, t, "orders_carts_expires_idx", &["tenant_id", "expires_at"], false);
        plan.create_table(
            Table::new("orders_cart_lines")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("cart_id"))
                .column(schema::uuid("variant_id"))
                .column(schema::big_integer("quantity"))
                .column(schema::timestamp_with_time_zone("added_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "cart_id", "variant_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in ["orders_cart_lines", "orders_carts"] {
            plan.drop_table(table);
        }
    }
}
