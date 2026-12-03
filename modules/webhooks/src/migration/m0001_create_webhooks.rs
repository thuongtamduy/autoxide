//! Bảng `webhooks_endpoint` (nơi nhận) và `webhooks_delivery` (mỗi lần gửi một event
//! tới một nơi nhận). Mọi bảng của module `webhooks` tên `webhooks_…`.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{ForeignKey, ForeignKeyAction, Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_webhooks"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("webhooks_endpoint")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("url", 2048))
                .column(schema::string_len("description", 200))
                // Cần bản gốc để ký mỗi lần gửi, nên không lưu dạng băm được.
                .column(schema::string_len("secret", 100))
                // Danh sách tên event, dạng JSON (`["*"]`: mọi event).
                .column(schema::text("events"))
                .column(schema::timestamp_with_time_zone_null("disabled_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_table(
            Table::new("webhooks_delivery")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("endpoint_id"))
                .column(schema::uuid("event_id"))
                .column(schema::string_len("event_name", 200))
                // Thân request đã dựng sẵn: mỗi lần thử gửi đúng cùng một nội dung.
                .column(schema::text("body"))
                // `pending`, `succeeded` hoặc `failed`.
                .column(schema::string_len("status", 16))
                .column(schema::integer("attempts"))
                .column(schema::integer_null("response_status"))
                .column(schema::text_null("last_error"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone_null("last_attempt_at"))
                .column(schema::timestamp_with_time_zone_null("delivered_at"))
                .foreign_key(
                    ForeignKey::new("webhooks_delivery_endpoint_fk")
                        .from("webhooks_delivery", ["endpoint_id"])
                        .to("webhooks_endpoint", ["id"])
                        .on_delete(ForeignKeyAction::Cascade),
                ),
        );
        // Một event chỉ được gửi tới một nơi nhận một lần, kể cả khi event được giao lại.
        // Index này cũng phục vụ danh sách lần gửi của một nơi nhận.
        plan.create_index(
            Index::unique("webhooks_delivery_endpoint_event_unique")
                .on("webhooks_delivery", ["endpoint_id", "event_id"]),
        );
        plan.create_index(
            Index::new("webhooks_delivery_endpoint_idx")
                .on("webhooks_delivery", ["endpoint_id", "id"]),
        );
        // Dọn lần gửi cũ theo thời gian.
        plan.create_index(
            Index::new("webhooks_delivery_created_idx").on("webhooks_delivery", ["created_at"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("webhooks_delivery");
        plan.drop_table("webhooks_endpoint");
    }
}
