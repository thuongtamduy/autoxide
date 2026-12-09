//! The job table of a module, `<module>_jobs` (job queue), in its current shape.

use crate::migration::schema;
use crate::migration::{Index, Plan, Table};

/// Adds the steps that create `<module>_jobs` to `plan`. Modules call it through
/// [`helper_tables`](crate::migration::helper_tables).
pub(crate) fn create_table(plan: &mut Plan, module: &str) {
    let table = super::table_name(module);
    plan.create_table(
        Table::new(&table)
            // `tenant_id` đứng đầu: mọi truy vấn của một khách đi theo index (bước 33).
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            .column(schema::string_len("kind", 128))
            // JSON dạng chữ: chạy giống nhau trên SQLite và Postgres.
            .column(schema::text("payload"))
            // Chạy được từ lúc này (hẹn giờ, hoặc chờ sau lần lỗi).
            .column(schema::timestamp_with_time_zone("run_at"))
            .column(schema::integer("attempts"))
            .column(schema::integer("max_attempts"))
            // Worker đang giữ job và tới lúc nào; hết hạn thì worker khác lấy.
            .column(schema::string_len_null("claimed_by", 64))
            .column(schema::timestamp_with_time_zone_null("claimed_until"))
            .column(schema::timestamp_with_time_zone_null("completed_at"))
            // Hỏng hẳn sau `max_attempts` lần: dead-letter queue.
            .column(schema::timestamp_with_time_zone_null("failed_at"))
            .column(schema::text_null("last_error"))
            // Khoá chống trùng trong một khách (vd mỗi khoảng của lịch định kỳ một job). `NULL` nhiều dòng cùng lúc
            // được, trên cả hai database.
            .column(schema::string_len_null("unique_key", 200))
            .column(schema::timestamp_with_time_zone("created_at"))
            // `traceparent` (W3C) của request xếp job: lần chạy nối vào trace của request.
            .column(schema::string_len_null("traceparent", 64)),
    );
    // Worker quét mọi khách tìm job tới lượt; lấy job của một khách theo index riêng.
    plan.create_index(
        Index::new(format!("{table}_pending_sweep_idx"))
            .on(&table, ["completed_at", "failed_at", "run_at"]),
    );
    plan.create_index(
        Index::new(format!("{table}_tenant_pending_idx"))
            .on(&table, ["tenant_id", "completed_at", "failed_at", "run_at"]),
    );
    plan.create_index(
        Index::unique(format!("{table}_unique_key")).on(&table, ["tenant_id", "unique_key"]),
    );
}

/// Adds the step that drops `<module>_jobs` to `plan`.
pub(crate) fn drop_table(plan: &mut Plan, module: &str) {
    plan.drop_table(super::table_name(module));
}
