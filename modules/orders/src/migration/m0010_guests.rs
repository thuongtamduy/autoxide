//! Mua không cần tài khoản: mã một lần gửi qua SMS (`orders_lookup_codes`), token xem
//! đơn (`orders_lookup_tokens`), chống trùng thao tác vãng lai theo `Idempotency-Key`
//! (`orders_guest_requests`) và bảng đếm của `Throttle` (`orders_throttle`). Chỉ lưu bản băm của mã
//! và token. Mọi index có `tenant_id` đứng đầu.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};

use super::index;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0010_guests"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("orders_lookup_codes")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("order_id"))
                // `lookup` (mở token xem đơn) hay `address` (OTP lần hai để đổi địa chỉ).
                .column(schema::string_len("purpose", 16))
                // Token xem đơn đã xin mã `address` (NULL với `lookup`).
                .column(schema::uuid_null("token_id"))
                // SHA-256 của (pepper của khách, id, mã).
                .column(schema::string_len("code_hash", 64))
                .column(schema::integer("attempts"))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .column(schema::timestamp_with_time_zone_null("consumed_at"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(
            plan,
            "orders_lookup_codes",
            "orders_lookup_codes_order_idx",
            &["tenant_id", "order_id", "purpose", "created_at"],
            false,
        );
        plan.create_table(
            Table::new("orders_lookup_tokens")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("order_id"))
                // Khoá liên hệ (`SecretKey::phone_key`) của số đã qua OTP.
                .column(schema::string_len("phone_hash", 64))
                // SHA-256 của token (token chỉ trả một lần).
                .column(schema::string_len("token_hash", 64))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .column(schema::timestamp_with_time_zone("otp_confirmed_at"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        let t = "orders_lookup_tokens";
        index(plan, t, "orders_lookup_tokens_hash_key", &["tenant_id", "token_hash"], true);
        index(plan, t, "orders_lookup_tokens_order_idx", &["tenant_id", "order_id"], false);
        index(plan, t, "orders_lookup_tokens_expiry_idx", &["tenant_id", "expires_at"], false);
        plan.create_table(
            Table::new("orders_guest_requests")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("order_id"))
                // `cancel`, `address`, `support`.
                .column(schema::string_len("action", 16))
                // `Idempotency-Key` của request.
                .column(schema::string_len("reference", 200))
                .column(schema::string_len("fingerprint", 64))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "order_id", "action", "reference"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in ["orders_guest_requests", "orders_lookup_tokens", "orders_lookup_codes"] {
            plan.drop_table(table);
        }
    }
}
