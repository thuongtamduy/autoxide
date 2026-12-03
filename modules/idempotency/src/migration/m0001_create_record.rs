//! Bảng `idempotency_record`: mỗi idempotency key đã dùng, kèm response lần đầu.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_record"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("idempotency_record")
                .column(schema::pk_uuid("id"))
                // Người gọi (băm thông tin xác thực) và key client gửi.
                .column(schema::string_len("scope", 64))
                .column(schema::string_len("key", 255))
                // Băm của method, đường dẫn và thân request lần đầu.
                .column(schema::string_len("fingerprint", 64))
                // Response lần đầu; `NULL` khi lần đầu còn đang chạy.
                .column(schema::integer_null("status"))
                .column(schema::text_null("headers"))
                .column(schema::binary_null("body"))
                // Lần đầu giữ quyền chạy tới lúc này; quá hạn mà chưa xong thì coi như đã chết.
                .column(schema::timestamp_with_time_zone("locked_until"))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        plan.create_index(
            Index::unique("idempotency_record_key_unique")
                .on("idempotency_record", ["scope", "key"]),
        );
        plan.create_index(
            Index::new("idempotency_record_expires_idx").on("idempotency_record", ["expires_at"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("idempotency_record");
    }
}
