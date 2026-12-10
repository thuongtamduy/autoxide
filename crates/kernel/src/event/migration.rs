//! The event table of a module, `<module>_events` (transactional outbox), in its current shape.

use crate::migration::schema;
use crate::migration::{Index, Plan, Table};

/// Adds the steps that create `<module>_events` to `plan`. Modules call it through
/// [`helper_tables`](crate::migration::helper_tables).
pub(crate) fn create_table(plan: &mut Plan, module: &str) {
    let table = super::table_name(module);
    plan.create_table(
        Table::new(&table)
            // `tenant_id` đứng đầu: mọi truy vấn của một khách đi theo index.
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            .column(schema::string_len("name", 128))
            .column(schema::uuid_null("actor_user_id"))
            // Người nhận của event chỉ tới một người (`EventInfo::to_recipient`), chép từ `recipient` của payload: luồng
            // thời gian thực đọc bù tin của một người theo index, không quét hộp thư của cả khách.
            .column(schema::uuid_null("recipient_user_id"))
            .column(schema::uuid_null("actor_api_key_id"))
            .column(schema::string_len_null("subject", 200))
            // JSON dạng chữ: chạy giống nhau trên SQLite và Postgres.
            .column(schema::text("payload"))
            .column(schema::timestamp_with_time_zone("occurred_at"))
            // Phần giao event.
            .column(schema::integer("attempts"))
            .column(schema::timestamp_with_time_zone("next_attempt_at"))
            .column(schema::timestamp_with_time_zone_null("claimed_until"))
            .column(schema::timestamp_with_time_zone_null("delivered_at"))
            .column(schema::timestamp_with_time_zone_null("failed_at"))
            .column(schema::text_null("last_error"))
            // `system` / `user` / `public`: event do người lạ gây ra (form công khai) khác event của hệ thống.
            .column(schema::string_len_null("actor_kind", 16))
            // Đường người làm vào khách (`direct` / `delegation` / `support`) và ID của lượt vào đó.
            .column(schema::string_len_null("actor_access", 16))
            .column(schema::uuid_null("actor_access_id"))
            // `traceparent` (W3C) của request ghi event: lượt giao nối vào trace của request.
            .column(schema::string_len_null("traceparent", 64)),
    );
    // Luồng thời gian thực đọc bù tin riêng của một người (lọc khách + người nhận, theo thứ tự ID).
    plan.create_index(
        Index::new(format!("{table}_recipient_idx"))
            .on(&table, ["tenant_id", "recipient_user_id", "id"]),
    );
    // Bộ phát tìm event chưa giao của mọi khách theo thời điểm được thử lại.
    plan.create_index(
        Index::new(format!("{table}_pending_sweep_idx"))
            .on(&table, ["delivered_at", "failed_at", "next_attempt_at"]),
    );
}

/// Adds the step that drops `<module>_events` to `plan`.
pub(crate) fn drop_table(plan: &mut Plan, module: &str) {
    plan.drop_table(super::table_name(module));
}
