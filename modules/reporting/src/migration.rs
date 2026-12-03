//! Migration của module `reporting`. Đã commit thì không sửa — thêm migration mới vào cuối [`all`].
//! Mọi bảng là cấp khách hàng; mọi unique / index bắt đầu bằng `tenant_id` (trừ index quét cả
//! database `…_sweep_idx`).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) fn all() -> Vec<Box<dyn MigrationTrait>> {
    vec![
        Box::new(CreateReporting),
        autoxide_kernel::job::jobs_migration("m0002_create_jobs", "reporting"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0003_tenancy_jobs",
            vec![autoxide_kernel::job::tenant_table("reporting")],
        ),
        Box::new(CreateRehomes),
        // `traceparent` của bảng job / event: lần chạy job, lượt giao event nối vào trace của request.
        autoxide_kernel::telemetry::trace_context_migration(
            "k0001_trace_context",
            "reporting",
            &[autoxide_kernel::migration::HelperTable::Jobs],
        ),
    ]
}

/// Nhật ký dời kho báo cáo khi tách / gộp khách (bước 38).
struct CreateRehomes;

impl autoxide_kernel::migration::Migration for CreateRehomes {
    fn name(&self) -> &'static str {
        "m0004_create_rehomes"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("reporting_rehomes")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("relocation_id"))
                .column(schema::uuid("from_root"))
                .column(schema::uuid("to_root"))
                .column(schema::string_len("status", 16))
                .column(schema::big_integer("moved_facts"))
                .column(schema::timestamp_with_time_zone("started_at"))
                .column(schema::timestamp_with_time_zone_null("finished_at")),
        );
        index(
            plan,
            "reporting_rehomes",
            "reporting_rehomes_started_idx",
            &["tenant_id", "started_at"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("reporting_rehomes");
    }
}

fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str], unique: bool) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}

struct CreateReporting;

const TABLES: [&str; 4] =
    ["reporting_daily", "reporting_fact_dimensions", "reporting_facts", "reporting_local_facts"];

impl autoxide_kernel::migration::Migration for CreateReporting {
    fn name(&self) -> &'static str {
        "m0001_create_reporting"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("reporting_local_facts")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("source_event_id"))
                .column(schema::integer("fact_index"))
                .column(schema::string_len("kind", 64))
                .column(schema::uuid("org_id"))
                .column(schema::timestamp_with_time_zone("occurred_at"))
                .column(schema::date("local_day"))
                .column(schema::big_integer_null("amount_minor"))
                .column(schema::string_len_null("amount_currency", 3))
                .column(schema::big_integer_null("quantity"))
                .column(schema::text("dimensions"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone_null("forwarded_at")),
        );
        // Nhận lại event không tạo bản trùng.
        index(
            plan,
            "reporting_local_facts",
            "reporting_local_facts_event_idx",
            &["tenant_id", "source_event_id", "fact_index"],
            true,
        );
        // Đẩy theo khách: số liệu chưa đẩy theo `id`.
        index(
            plan,
            "reporting_local_facts",
            "reporting_local_facts_pending_idx",
            &["tenant_id", "forwarded_at", "id"],
            false,
        );
        // Lịch dọn quét cả database theo lúc đẩy.
        index(
            plan,
            "reporting_local_facts",
            "reporting_local_facts_forwarded_sweep_idx",
            &["forwarded_at"],
            false,
        );
        plan.create_table(
            Table::new("reporting_facts")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("source_tenant_id"))
                .column(schema::string_len("kind", 64))
                .column(schema::uuid("org_id"))
                .column(schema::timestamp_with_time_zone("occurred_at"))
                .column(schema::date("local_day"))
                .column(schema::big_integer_null("amount_minor"))
                .column(schema::string_len_null("amount_currency", 3))
                .column(schema::big_integer_null("quantity"))
                .column(schema::text("dimensions"))
                .column(schema::timestamp_with_time_zone("received_at")),
        );
        index(
            plan,
            "reporting_facts",
            "reporting_facts_source_idx",
            &["tenant_id", "source_tenant_id", "id"],
            true,
        );
        index(
            plan,
            "reporting_facts",
            "reporting_facts_kind_idx",
            &["tenant_id", "kind", "local_day"],
            false,
        );
        index(
            plan,
            "reporting_facts",
            "reporting_facts_source_kind_idx",
            &["tenant_id", "source_tenant_id", "kind", "local_day"],
            false,
        );
        plan.create_table(
            Table::new("reporting_fact_dimensions")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("fact_id"))
                .column(schema::string_len("name", 64))
                .column(schema::string_len("value", 100))
                .primary_key(["tenant_id", "fact_id", "name"]),
        );
        index(
            plan,
            "reporting_fact_dimensions",
            "reporting_fact_dimensions_value_idx",
            &["tenant_id", "name", "value", "fact_id"],
            false,
        );
        plan.create_table(
            Table::new("reporting_daily")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("source_tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("kind", 64))
                .column(schema::date("local_day"))
                .column(schema::string_len("currency", 3))
                .column(schema::big_integer("amount_minor"))
                .column(schema::big_integer("quantity"))
                .column(schema::big_integer("fact_count"))
                .primary_key([
                    "tenant_id",
                    "source_tenant_id",
                    "org_id",
                    "kind",
                    "local_day",
                    "currency",
                ]),
        );
        // Tổng theo loại và ngày của cả cây (mọi khách nguồn).
        index(
            plan,
            "reporting_daily",
            "reporting_daily_kind_idx",
            &["tenant_id", "kind", "local_day"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in TABLES {
            plan.drop_table(table);
        }
    }
}
