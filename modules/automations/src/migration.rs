//! Migration của module `automations`. Đã commit thì không sửa — thêm migration mới vào cuối [`all`].
//! Mọi bảng là cấp khách hàng; mọi unique / index bắt đầu bằng `tenant_id` (trừ index quét cả
//! database `…_sweep_idx` của lịch).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Index, Plan, Table};

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(CreateAutomations),
        autoxide_kernel::event::outbox_migration("m0002_create_events", "automations"),
        autoxide_kernel::event::outbox_actor_migration("m0003_add_event_actor", "automations"),
        autoxide_kernel::job::jobs_migration("m0004_create_jobs", "automations"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0005_tenancy_helpers",
            vec![
                autoxide_kernel::event::tenant_table("automations"),
                autoxide_kernel::job::tenant_table("automations"),
            ],
        ),
        autoxide_kernel::event::outbox_access_migration("m0006_event_access", "automations"),
        Box::new(RuleCredential),
        // `traceparent` của bảng job / event: lần chạy job, lượt giao event nối vào trace của request.
        autoxide_kernel::telemetry::trace_context_migration(
            "k0001_trace_context",
            "automations",
            &[
                autoxide_kernel::migration::HelperTable::Events,
                autoxide_kernel::migration::HelperTable::Jobs,
            ],
        ),
        Box::new(RunOwner),
    ]
}

/// Luật tạo / sửa / bật bằng API key mang quyền của key:
/// `run_as_api_key` (ID key, để tắt luật khi key bị thu hồi) và `run_as_limit` (bản chụp quyền của
/// key — permission, hàng rào nút — JSON `PrincipalSnapshot`). Cả hai `NULL`: người dùng đăng nhập.
struct RuleCredential;

impl autoxide_kernel::migration::Migration for RuleCredential {
    fn name(&self) -> &'static str {
        "m0007_rule_credential"
    }

    fn up(&self, plan: &mut Plan) {
        // Mỗi lệnh một cột: SQLite chỉ thêm được một cột mỗi `ALTER TABLE`.
        for column in [schema::uuid_null("run_as_api_key"), schema::text_null("run_as_limit")] {
            plan.alter_table(Alter::table("automations_rules").add_column(column));
        }
        index(
            plan,
            "automations_rules",
            "automations_rules_api_key_idx",
            &["tenant_id", "run_as_api_key"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("automations_rules_api_key_idx", "automations_rules");
        for column in ["run_as_limit", "run_as_api_key"] {
            plan.alter_table(Alter::table("automations_rules").drop_column(column));
        }
    }
}

/// Chủ của lần chạy (`rule_owner`) là người tạo luật, như chủ của luật: danh sách lần chạy và hộp việc lọc được độ
/// sâu `own` bằng cột này. Lần chạy cũ lấy từ luật; luật đã xoá thì để trống (độ sâu `own` không tới).
struct RunOwner;

/// Điền chủ cho lần chạy cũ từ luật cùng khách (câu chung của SQLite và Postgres).
pub(crate) const RUN_OWNER_BACKFILL: &str = "UPDATE automations_runs SET rule_owner = (SELECT r.created_by \
     FROM automations_rules r WHERE r.tenant_id = automations_runs.tenant_id AND r.id = automations_runs.rule_id) \
     WHERE rule_owner IS NULL";

impl autoxide_kernel::migration::Migration for RunOwner {
    fn name(&self) -> &'static str {
        "m0008_run_owner"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("automations_runs").add_column(schema::uuid_null("rule_owner")),
        );
        // tenant-scope: migration điền chủ cho lần chạy cũ của mọi khách, nối luật cùng khách.
        plan.sql(RUN_OWNER_BACKFILL);
        // Danh sách lần chạy với độ sâu `own`: lọc theo chủ, sắp theo `id`.
        index(
            plan,
            "automations_runs",
            "automations_runs_owner_idx",
            &["tenant_id", "rule_owner", "id"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("automations_runs_owner_idx", "automations_runs");
        plan.alter_table(Alter::table("automations_runs").drop_column("rule_owner"));
    }
}

fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str], unique: bool) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}

struct CreateAutomations;

const TABLES: [&str; 5] = [
    "automations_metric_seen",
    "automations_metric_hours",
    "automations_run_keys",
    "automations_runs",
    "automations_rules",
];

impl autoxide_kernel::migration::Migration for CreateAutomations {
    fn name(&self) -> &'static str {
        "m0001_create_automations"
    }

    fn up(&self, plan: &mut Plan) {
        // Luật. Thân luật (kích hoạt, điều kiện, hành động) lưu JSON dạng chữ: chạy giống nhau trên
        // SQLite và Postgres; cột rời chỉ cho phần cần lọc bằng index.
        plan.create_table(
            Table::new("automations_rules")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("name", 200))
                .column(schema::text_null("description"))
                .column(schema::string_len("trigger_type", 16))
                // Tên event của kích hoạt `event`; số liệu (`fact:…`, `summary:…`) của `metric`.
                .column(schema::string_len_null("trigger_ref", 160))
                .column(schema::text("trigger"))
                .column(schema::text("conditions"))
                .column(schema::text("actions"))
                .column(schema::string_len("status", 24))
                .column(schema::string_len_null("status_reason", 64))
                .column(schema::string_len("timezone", 64))
                .column(schema::uuid("run_as"))
                .column(schema::uuid("created_by"))
                .column(schema::string_len("created_by_kind", 16))
                .column(schema::uuid("updated_by"))
                .column(schema::integer("version"))
                .column(schema::timestamp_with_time_zone_null("next_run_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Event đến: luật đang chạy của khách nghe đúng event đó.
        index(
            plan,
            "automations_rules",
            "automations_rules_trigger_idx",
            &["tenant_id", "trigger_type", "trigger_ref", "status"],
            false,
        );
        // Danh sách theo nhánh: `org_id IN (nhánh)` rồi sắp theo `id`.
        index(
            plan,
            "automations_rules",
            "automations_rules_org_idx",
            &["tenant_id", "org_id", "id"],
            false,
        );
        // Lịch quét cả database: luật tới hạn chạy theo lịch / kiểm số liệu.
        index(
            plan,
            "automations_rules",
            "automations_rules_due_sweep_idx",
            &["status", "next_run_at"],
            false,
        );
        // Lần chạy: bản chụp thân luật lúc kích hoạt (sửa luật không đổi lần chạy đang dở), dữ liệu
        // kích hoạt, nhật ký từng bước.
        plan.create_table(
            Table::new("automations_runs")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("rule_id"))
                .column(schema::integer("rule_version"))
                .column(schema::string_len("trigger_key", 200))
                .column(schema::uuid_null("event_id"))
                .column(schema::string_len_null("event_name", 128))
                .column(schema::integer("depth"))
                .column(schema::string_len("status", 24))
                .column(schema::integer("cursor"))
                .column(schema::text("context"))
                .column(schema::text("definition"))
                .column(schema::text("steps"))
                .column(schema::string_len_null("error_code", 128))
                .column(schema::text_null("error_message"))
                .column(schema::integer_null("approval_step"))
                .column(schema::uuid_null("decided_by"))
                .column(schema::uuid_null("triggered_by"))
                .column(schema::timestamp_with_time_zone_null("resume_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .column(schema::timestamp_with_time_zone_null("finished_at")),
        );
        // Lần chạy của một luật (danh sách, đếm số lần chạy trong giờ).
        index(
            plan,
            "automations_runs",
            "automations_runs_rule_idx",
            &["tenant_id", "rule_id", "created_at"],
            false,
        );
        // Danh sách theo trạng thái (hộp việc: chờ duyệt).
        index(
            plan,
            "automations_runs",
            "automations_runs_status_idx",
            &["tenant_id", "status", "id"],
            false,
        );
        index(
            plan,
            "automations_runs",
            "automations_runs_org_idx",
            &["tenant_id", "org_id", "id"],
            false,
        );
        // Dọn lần chạy cũ (quét cả database).
        index(
            plan,
            "automations_runs",
            "automations_runs_created_sweep_idx",
            &["created_at"],
            false,
        );
        // Khoá chống chạy trùng: một luật chạy một lần cho mỗi event (nhận lại event), mỗi khe lịch
        // hay mỗi kỳ số liệu.
        plan.create_table(
            Table::new("automations_run_keys")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("rule_id"))
                .column(schema::string_len("trigger_key", 200))
                .column(schema::uuid("run_id"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "rule_id", "trigger_key"]),
        );
        index(
            plan,
            "automations_run_keys",
            "automations_run_keys_created_sweep_idx",
            &["created_at"],
            false,
        );
        // Số liệu theo giờ UTC (cộng ra ngày theo múi giờ nào cũng đúng): tổng của số liệu báo cáo
        // (`fact:<loại>`) hay mẫu đọc của số liệu tóm tắt (`summary:<id>`). `currency` rỗng khi không
        // phải tiền.
        plan.create_table(
            Table::new("automations_metric_hours")
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("source", 160))
                .column(schema::timestamp_with_time_zone("hour"))
                .column(schema::string_len("currency", 3))
                .column(schema::big_integer("value"))
                .column(schema::big_integer("samples"))
                .primary_key(["tenant_id", "source", "hour", "currency"]),
        );
        index(
            plan,
            "automations_metric_hours",
            "automations_metric_hours_sweep_idx",
            &["hour"],
            false,
        );
        // Event số liệu đã cộng (nhận lại event không cộng hai lần).
        plan.create_table(
            Table::new("automations_metric_seen")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("event_id"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "event_id"]),
        );
        index(
            plan,
            "automations_metric_seen",
            "automations_metric_seen_created_sweep_idx",
            &["created_at"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in TABLES {
            plan.drop_table(table);
        }
    }
}
