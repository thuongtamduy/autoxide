//! Migration that creates a module's job table.

use crate::migration::prelude::*;
use crate::migration::schema;
use crate::migration::{Index, Plan, Table};

/// Migration that creates the `<module>_jobs` table. A module that uses the job queue adds it to its list of
/// migrations, like [`outbox_migration`](crate::event::outbox_migration).
pub fn jobs_migration(name: &'static str, module: &'static str) -> Box<dyn MigrationTrait> {
    Box::new(JobsMigration { name, module })
}

struct JobsMigration {
    name: &'static str,
    module: &'static str,
}

impl crate::migration::Migration for JobsMigration {
    fn name(&self) -> &'static str {
        self.name
    }

    fn up(&self, plan: &mut Plan) {
        let table = super::table_name(self.module);
        plan.create_table(
            Table::new(&table)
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
                // Khoá chống trùng (vd mỗi khoảng của lịch định kỳ một job). `NULL` nhiều
                // dòng cùng lúc được, trên cả hai database.
                .column(schema::string_len_null("unique_key", 200))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        plan.create_index(
            Index::new(format!("{table}_pending_idx"))
                .on(&table, ["completed_at", "failed_at", "run_at"]),
        );
        plan.create_index(Index::unique(format!("{table}_unique_key")).on(&table, ["unique_key"]));
    }

    fn down(&self, plan: &mut Plan) {
        let table = super::table_name(self.module);
        plan.drop_table(&table);
    }
}

/// The `<module>_jobs` table after the per-tenant upgrade (step 33 A4): `tenant_id` first; a per-tenant
/// deduplication key; the worker's scan index (all tenants) `..._pending_sweep_idx` and the per-tenant
/// claim index `..._tenant_pending_idx`. Add it to the module's migrations like
/// [`event::tenant_table`](crate::event::tenant_table).
pub fn tenant_table(module: &str) -> crate::tenancy::migration::TenantTable {
    let table = super::table_name(module);
    crate::tenancy::migration::TenantTable::new(&table)
        .sweep_index(format!("{table}_pending_sweep_idx"), ["completed_at", "failed_at", "run_at"])
        .index(
            format!("{table}_tenant_pending_idx"),
            ["tenant_id", "completed_at", "failed_at", "run_at"],
        )
        .drop_index(format!("{table}_pending_idx"))
        .unique(format!("{table}_unique_key"), ["tenant_id", "unique_key"])
}
