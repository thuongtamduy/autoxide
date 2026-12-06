//! Migration của module `analytics`. Đã commit thì không sửa — thêm migration mới vào cuối [`all`].
//! Mọi bảng là cấp khách hàng (`tenant_id` đứng đầu mọi index).
//!
//! - `analytics_events`: sự kiện thô, giữ ngắn (`AUTOXIDE_ANALYTICS_RAW_RETENTION_DAYS`).
//! - `analytics_daily`, `analytics_funnel_daily`: số gộp theo ngày — báo cáo chỉ đọc hai bảng này.
//! - `analytics_day_keys`: khoá ngẫu nhiên của từng ngày cho khoá phiên; xoá khi ngày qua.
//! - `analytics_rollups`: ngày nào đã gộp xong (không cần gộp lại).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(CreateTables),
        // Bảng `analytics_jobs`: job gộp mỗi giờ và dọn mỗi ngày.
        autoxide_kernel::job::jobs_migration("m0002_create_jobs", "analytics"),
        // Bảng `analytics_throttle`: giới hạn số sự kiện theo khối mạng đã băm.
        autoxide_kernel::unstable::throttle::throttle_migration(
            "m0003_create_throttle",
            "analytics",
        ),
        autoxide_kernel::tenancy::migration::adopt(
            "m0004_tenancy_helpers",
            vec![
                autoxide_kernel::job::tenant_table("analytics"),
                autoxide_kernel::unstable::throttle::tenant_table("analytics"),
            ],
        ),
        // `traceparent` của bảng job / event: lần chạy job, lượt giao event nối vào trace của request.
        autoxide_kernel::telemetry::trace_context_migration(
            "k0001_trace_context",
            "analytics",
            &[autoxide_kernel::migration::HelperTable::Jobs],
        ),
    ]
}

fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str], unique: bool) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}

struct CreateTables;

impl autoxide_kernel::migration::Migration for CreateTables {
    fn name(&self) -> &'static str {
        "m0001_create_analytics"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("analytics_events")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                // Website: nút của cây tổ chức (gốc = cả khách). Chỉ giữ ID, không foreign key.
                .column(schema::uuid("site_org_id"))
                .column(schema::timestamp_with_time_zone("occurred_at"))
                // Ngày UTC `YYYY-MM-DD`: gộp và dọn theo ngày bằng so sánh chuỗi, chạy giống
                // nhau trên hai database.
                .column(schema::string_len("day", 10))
                .column(schema::string_len("type", 64))
                .column(schema::string_len("session_key", 32))
                // Chỉ khi người dùng đồng ý theo dõi theo người.
                .column(schema::uuid_null("user_id"))
                .column(schema::string_len("path", 512))
                .column(schema::string_len_null("referrer_host", 255))
                // Nguồn: `utm_source`, tên miền giới thiệu ngoài website, hay `direct`.
                .column(schema::string_len("source", 255))
                // Sự kiện đến từ ngoài website (không phải bấm link trong chính website).
                .column(schema::boolean("landing"))
                .column(schema::string_len_null("utm_source", 100))
                .column(schema::string_len_null("utm_medium", 100))
                .column(schema::string_len_null("utm_campaign", 100))
                .column(schema::string_len_null("utm_term", 100))
                .column(schema::string_len_null("utm_content", 100))
                .column(schema::string_len_null("object", 200))
                // JSON.
                .column(schema::text_null("props")),
        );
        index(
            plan,
            "analytics_events",
            "analytics_events_time_idx",
            &["tenant_id", "occurred_at"],
            false,
        );
        index(plan, "analytics_events", "analytics_events_day_idx", &["tenant_id", "day"], false);
        index(
            plan,
            "analytics_events",
            "analytics_events_user_idx",
            &["tenant_id", "user_id"],
            false,
        );
        plan.create_table(
            Table::new("analytics_daily")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("site_org_id"))
                .column(schema::string_len("day", 10))
                // `total`, `page`, `source`, `campaign`, `object`, `type`.
                .column(schema::string_len("dimension", 16))
                .column(schema::string_len("value", 512))
                .column(schema::big_integer("views"))
                .column(schema::big_integer("visitors"))
                .column(schema::big_integer("events"))
                .column(schema::big_integer("bounces")),
        );
        // Khoá của dòng, cũng là index của báo cáo: một website, một chiều, một khoảng ngày.
        index(
            plan,
            "analytics_daily",
            "analytics_daily_key",
            &["tenant_id", "site_org_id", "dimension", "day", "value"],
            true,
        );
        index(plan, "analytics_daily", "analytics_daily_day_idx", &["tenant_id", "day"], false);
        plan.create_table(
            Table::new("analytics_funnel_daily")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("site_org_id"))
                .column(schema::string_len("day", 10))
                .column(schema::string_len("funnel", 64))
                .column(schema::integer("step"))
                .column(schema::string_len("step_key", 64))
                .column(schema::big_integer("sessions")),
        );
        index(
            plan,
            "analytics_funnel_daily",
            "analytics_funnel_daily_key",
            &["tenant_id", "site_org_id", "funnel", "day", "step"],
            true,
        );
        index(
            plan,
            "analytics_funnel_daily",
            "analytics_funnel_daily_day_idx",
            &["tenant_id", "day"],
            false,
        );
        plan.create_table(
            Table::new("analytics_day_keys")
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("day", 10))
                .column(schema::string_len("key", 64))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "day"]),
        );
        plan.create_table(
            Table::new("analytics_rollups")
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("day", 10))
                .column(schema::timestamp_with_time_zone("rolled_at"))
                .primary_key(["tenant_id", "day"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in [
            "analytics_rollups",
            "analytics_day_keys",
            "analytics_funnel_daily",
            "analytics_daily",
            "analytics_events",
        ] {
            plan.drop_table(table);
        }
    }
}
