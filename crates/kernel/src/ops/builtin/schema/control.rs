//! Control-plane tables of the kernel: they describe the tenants and their databases and belong to no tenant. Every
//! database has the same schema; only the control database has data.

use crate::migration::schema;
use crate::migration::{Index, Plan, Table};

pub(super) fn create(plan: &mut Plan) {
    // `kernel_secrets`: Khoá gốc chương trình tự sinh (tên → giá trị), khi không cấu hình `AUTOXIDE_SECRET_KEY`.
    plan.create_table(
        Table::new("kernel_secrets")
            .column(schema::string_len("name", 64).primary_key())
            .column(schema::text("value"))
            .column(schema::timestamp_with_time_zone("created_at")),
    );
    placements(plan);
    plan.create_table(tenants());
    plan.create_index(Index::new("kernel_tenants_parent_idx").on("kernel_tenants", ["parent_id"]));
    plan.create_index(
        Index::new("kernel_tenants_placement_idx").on("kernel_tenants", ["placement_id"]),
    );
    plan.create_index(
        Index::new("kernel_tenants_sandbox_expiry_idx")
            .on("kernel_tenants", ["kind", "sandbox_expires_at"]),
    );
    plan.create_index(
        Index::new("kernel_tenants_sandbox_of_idx").on("kernel_tenants", ["sandbox_of"]),
    );
    plan.create_index(Index::unique("kernel_tenants_slug_unique").on("kernel_tenants", ["slug"]));
    // `kernel_tenant_domains`: Tên miền riêng của khách và lượt xác minh TXT; một tên miền đã xác minh thuộc đúng một khách (index một phần).
    plan.create_table(
        Table::new("kernel_tenant_domains")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            // Nút trong cây tổ chức.
            .column(schema::uuid_null("org_id"))
            .column(schema::string_len("domain", 253))
            .column(schema::string_len("status", 16))
            .column(schema::string_len("verification_token", 64))
            .column(schema::timestamp_with_time_zone_null("verified_at"))
            .column(schema::timestamp_with_time_zone_null("last_checked_at"))
            .column(schema::string_len_null("check_error", 200))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .column(schema::integer("check_failures").default(0)),
    );
    plan.create_index(
        Index::new("kernel_tenant_domains_check_sweep_idx")
            .on("kernel_tenant_domains", ["status", "last_checked_at"]),
    );
    plan.create_index(
        Index::unique("kernel_tenant_domains_domain_tenant_unique")
            .on("kernel_tenant_domains", ["domain", "tenant_id"]),
    );
    plan.create_index(
        Index::new("kernel_tenant_domains_tenant_idx")
            .on("kernel_tenant_domains", ["tenant_id", "id"]),
    );
    plan.create_index(
        Index::unique("kernel_tenant_domains_verified_unique")
            .on("kernel_tenant_domains", ["domain"])
            .filter(r#""status" = 'verified'"#),
    );
    moves(plan);
    // `kernel_tenant_exports`: Lượt xuất toàn bộ dữ liệu một khách; mỗi khách nhiều nhất một lượt chưa xong (index unique một phần).
    plan.create_table(
        Table::new("kernel_tenant_exports")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("status", 16))
            .column(schema::string_len("reason", 32))
            .column(schema::uuid_null("requested_by"))
            .column(schema::text("tables"))
            .column(schema::big_integer_null("size"))
            .column(schema::text_null("error"))
            .column(schema::string_len_null("link_hash", 64))
            .column(schema::timestamp_with_time_zone_null("link_expires_at"))
            .column(schema::timestamp_with_time_zone_null("expires_at"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    plan.create_index(
        Index::new("kernel_tenant_exports_expiry_idx")
            .on("kernel_tenant_exports", ["status", "expires_at"]),
    );
    plan.create_index(
        Index::new("kernel_tenant_exports_tenant_idx")
            .on("kernel_tenant_exports", ["tenant_id", "id"]),
    );
    plan.create_index(
        Index::unique("kernel_tenant_exports_unfinished_unique")
            .on("kernel_tenant_exports", ["tenant_id"])
            .filter(r#""status" IN ('pending', 'running')"#),
    );
    migration_runs(plan);
    relocations(plan);
    // `kernel_backups`: Sổ các lượt backup theo lịch; `active_key` unique: mỗi database một lượt đang chạy.
    plan.create_table(
        Table::new("kernel_backups")
            .column(schema::pk_uuid("id"))
            .column(schema::string_len("database_key", 64))
            .column(schema::string_len("status", 16))
            .column(schema::string_len_null("active_key", 80))
            .column(schema::string_len("storage_prefix", 255))
            .column(schema::timestamp_with_time_zone("started_at"))
            .column(schema::timestamp_with_time_zone("heartbeat_at"))
            .column(schema::timestamp_with_time_zone_null("finished_at"))
            .column(schema::big_integer_null("size_bytes"))
            .column(schema::big_integer_null("rows"))
            .column(schema::big_integer_null("files"))
            .column(schema::integer_null("tables"))
            .column(schema::string_len("autoxide_version", 32))
            .column(schema::text_null("error"))
            .column(schema::timestamp_with_time_zone_null("pinned_until"))
            // Bảng có dữ liệu mà không module nào sở hữu, bị bỏ khỏi bản backup (tên, cách nhau bằng `,`); NULL: không bỏ gì.
            .column(schema::text_null("left_out")),
    );
    plan.create_index(
        Index::unique("kernel_backups_active_key").on("kernel_backups", ["active_key"]),
    );
    plan.create_index(
        Index::new("kernel_backups_database_started")
            .on("kernel_backups", ["database_key", "started_at"]),
    );
    // `kernel_dormant_seeds`: Module tắt lúc tạo khách: gieo dữ liệu khởi đầu khi bật lại.
    plan.create_table(
        Table::new("kernel_dormant_seeds")
            .column(schema::string_len("module", 64))
            .column(schema::uuid("tenant_id"))
            .column(schema::timestamp_with_time_zone("marked_at"))
            .primary_key(["module", "tenant_id"]),
    );
    plan_tables(plan);
    usage_ledger(plan);
    flags(plan);
}

/// The plans `m0014_tenant_limits` replaced with limit levels (built again when it is rolled back).
pub(super) fn plan_tables(plan: &mut Plan) {
    // `kernel_plans`: Gói là dữ liệu: module, tính năng, hạn mức (JSON chữ); tối đa một gói mặc định.
    plan.create_table(
        Table::new("kernel_plans")
            .column(schema::pk_uuid("id"))
            .column(schema::string_len("code", 64))
            .column(schema::string_len("name", 200))
            .column(schema::boolean("is_default"))
            .column(schema::text("modules"))
            .column(schema::text("features"))
            .column(schema::text("limits"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    plan.create_index(Index::unique("kernel_plans_code_unique").on("kernel_plans", ["code"]));
    // Hai request đặt gói mặc định cùng lúc: index unique một phần chặn bên sau.
    plan.create_index(
        Index::unique("kernel_plans_default_unique")
            .on("kernel_plans", ["is_default"])
            .filter("is_default"),
    );
    // `kernel_tenant_plans`: Gói gán cho từng khách (một dòng mỗi khách) kèm ghi đè hạn mức.
    plan.create_table(
        Table::new("kernel_tenant_plans")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("plan_id"))
            .column(schema::text("limits"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    plan.create_index(
        Index::unique("kernel_tenant_plans_tenant_unique").on("kernel_tenant_plans", ["tenant_id"]),
    );
    plan.create_index(
        Index::new("kernel_tenant_plans_plan_idx").on("kernel_tenant_plans", ["plan_id"]),
    );
}

pub(super) fn drop_plan_tables(plan: &mut Plan) {
    plan.drop_table("kernel_tenant_plans");
    plan.drop_table("kernel_plans");
}

/// The usage ledger of the limits (`entitlement::provider`).
fn usage_ledger(plan: &mut Plan) {
    // `kernel_usage`: Lượng đang dùng mỗi hạn mức (kỳ `0000-00-00` cho đếm / lượng, ngày đầu tháng cho đo theo kỳ).
    plan.create_table(
        Table::new("kernel_usage")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("limit_key", 128))
            .column(schema::string_len("period_start", 10))
            .column(schema::big_integer("used"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    plan.create_index(
        Index::unique("kernel_usage_key_unique")
            .on("kernel_usage", ["tenant_id", "limit_key", "period_start"]),
    );
    // `kernel_usage_holds`: Chỗ giữ trước khi module ghi (`held` có hạn → `confirmed` / `released`).
    plan.create_table(
        Table::new("kernel_usage_holds")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("limit_key", 128))
            .column(schema::string_len("reference", 200))
            .column(schema::big_integer("amount"))
            .column(schema::string_len("status", 16))
            .column(schema::timestamp_with_time_zone("expires_at"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    plan.create_index(
        Index::unique("kernel_usage_holds_reference_unique")
            .on("kernel_usage_holds", ["tenant_id", "limit_key", "reference"]),
    );
    plan.create_index(
        Index::new("kernel_usage_holds_due_idx").on("kernel_usage_holds", ["status", "expires_at"]),
    );
    // Ảnh sổ của đối soát: chỗ giữ / đã xác nhận của một khách theo trạng thái.
    plan.create_index(
        Index::new("kernel_usage_holds_tenant_status_idx")
            .on("kernel_usage_holds", ["tenant_id", "status", "limit_key"]),
    );
    // `kernel_usage_records`: Từng lần ghi lượng dùng theo kỳ; `reference` unique chống ghi trùng.
    plan.create_table(
        Table::new("kernel_usage_records")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("limit_key", 128))
            .column(schema::string_len("period_start", 10))
            .column(schema::big_integer("quantity"))
            .column(schema::string_len("reference", 200))
            .column(schema::timestamp_with_time_zone("recorded_at")),
    );
    plan.create_index(
        Index::unique("kernel_usage_records_reference_unique")
            .on("kernel_usage_records", ["tenant_id", "limit_key", "reference"]),
    );
    plan.create_index(
        Index::new("kernel_usage_records_recorded_idx").on("kernel_usage_records", ["recorded_at"]),
    );
}

/// Platform-wide state of feature flags (`ops::flags`).
fn flags(plan: &mut Plan) {
    // `kernel_flags`: Trạng thái toàn hệ thống của feature flag (mặc định, phần trăm rollout); chỉ flag đã đổi có dòng.
    plan.create_table(
        Table::new("kernel_flags")
            .column(schema::string_len("key", 128))
            .column(schema::boolean_null("enabled"))
            .column(schema::small_integer_null("rollout_percent"))
            .column(schema::uuid_null("updated_by"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .primary_key(["key"]),
    );
}

/// `kernel_placements`: dropped again by [`super::dropped`], whose `down` creates it.
pub(super) fn placements(plan: &mut Plan) {
    // `kernel_placements`: Nơi đặt dữ liệu khách: database chính (`main`) hay database riêng; URL kết nối mã hoá (`sealed:…`), NULL = `DATABASE_URL`.
    plan.create_table(
        Table::new("kernel_placements")
            .column(schema::pk_uuid("id"))
            .column(schema::string_len("name", 63))
            .column(schema::string_len("kind", 16))
            .column(schema::string_len("backend", 16))
            // URL kết nối, mã hoá (`sealed:…`); NULL = `DATABASE_URL`.
            .column(schema::text_null("url_sealed"))
            .column(schema::text_null("read_url_sealed"))
            // Nơi lưu file riêng của khách `dedicated` (mã hoá); NULL = nơi lưu chung.
            .column(schema::text_null("storage_sealed"))
            .column(schema::string_len("schema_state", 16))
            .column(schema::timestamp_with_time_zone_null("schema_checked_at"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    plan.create_index(
        Index::unique("kernel_placements_name_unique").on("kernel_placements", ["name"]),
    );
}

/// `kernel_migration_runs`: dropped again by [`super::dropped`], whose `down` creates it.
pub(super) fn migration_runs(plan: &mut Plan) {
    // `kernel_migration_runs`: Lượt migrate placement / nâng cấp / lùi bản; `active_key` unique: mỗi lúc một lượt đang chạy.
    plan.create_table(
        Table::new("kernel_migration_runs")
            .column(schema::pk_uuid("id"))
            .column(schema::string_len_null("placement", 64))
            .column(schema::string_len("status", 16))
            .column(schema::uuid_null("requested_by"))
            .column(schema::text("result"))
            .column(schema::text_null("error"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .column(schema::string_len_null("active_key", 16))
            .column(schema::string_len("kind", 16).default("placements"))
            .column(schema::string_len_null("from_version", 32))
            .column(schema::string_len_null("to_version", 32))
            .column(schema::string_len_null("backup", 1024)),
    );
    plan.create_index(
        Index::unique("kernel_migration_runs_active_key_idx")
            .on("kernel_migration_runs", ["active_key"]),
    );
}

/// `kernel_tenants` as version 0.9 creates it: [`super::dropped`] drops some columns, and its `down` rebuilds the table.
pub(super) fn tenants() -> Table {
    // `kernel_tenants`: Sổ khách: khách cha (không foreign key), placement, chỉ đọc, khách thử nghiệm (sandbox).
    Table::new("kernel_tenants")
        .column(schema::pk_uuid("id"))
        .column(schema::string_len("slug", 63))
        .column(schema::string_len("name", 200))
        .column(schema::string_len("status", 16))
        // Khách cha; không foreign key.
        .column(schema::uuid_null("parent_id"))
        .column(schema::uuid("placement_id"))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::timestamp_with_time_zone("updated_at"))
        .column(schema::boolean("read_only").default(false))
        .column(schema::string_len("kind", 16).default("production"))
        .column(schema::uuid_null("sandbox_of"))
        .column(schema::timestamp_with_time_zone_null("sandbox_expires_at"))
        .column(schema::text_null("sandbox_options"))
}

/// `kernel_tenant_moves`: dropped again by [`super::dropped`], whose `down` creates it.
pub(super) fn moves(plan: &mut Plan) {
    // `kernel_tenant_moves`: Lượt dời khách giữa các placement.
    plan.create_table(
        Table::new("kernel_tenant_moves")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("from_placement_id"))
            .column(schema::uuid("to_placement_id"))
            .column(schema::boolean("keep_source"))
            .column(schema::string_len("state", 16))
            .column(schema::text("tables"))
            .column(schema::text_null("error"))
            .column(schema::string_len_null("runner", 64))
            .column(schema::timestamp_with_time_zone_null("runner_until"))
            .column(schema::timestamp_with_time_zone("moving_since"))
            .column(schema::uuid_null("requested_by"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .column(schema::timestamp_with_time_zone_null("finished_at"))
            .column(schema::boolean("gave_up").default(false)),
    );
    plan.create_index(
        Index::new("kernel_tenant_moves_tenant_idx").on("kernel_tenant_moves", ["tenant_id", "id"]),
    );
}

/// `kernel_relocations`: dropped again by [`super::dropped`], whose `down` creates it.
pub(super) fn relocations(plan: &mut Plan) {
    // `kernel_relocations`: Lượt tách / gộp khách.
    plan.create_table(
        Table::new("kernel_relocations")
            .column(schema::pk_uuid("id"))
            .column(schema::string_len("kind", 16))
            .column(schema::string_len("state", 16))
            .column(schema::uuid("source_tenant_id"))
            .column(schema::uuid_null("target_tenant_id"))
            .column(schema::uuid_null("org_id"))
            .column(schema::uuid_null("placement_id"))
            .column(schema::text("options"))
            .column(schema::text_null("plan"))
            .column(schema::text("tables"))
            .column(schema::text_null("error"))
            .column(schema::string_len_null("runner", 64))
            .column(schema::timestamp_with_time_zone_null("runner_until"))
            .column(schema::uuid_null("requested_by"))
            .column(schema::uuid_null("created_by"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .column(schema::timestamp_with_time_zone_null("finished_at")),
    );
    plan.create_index(
        Index::new("kernel_relocations_source_idx")
            .on("kernel_relocations", ["source_tenant_id", "state"]),
    );
    plan.create_index(
        Index::new("kernel_relocations_state_idx")
            .on("kernel_relocations", ["state", "created_at"]),
    );
    plan.create_index(
        Index::new("kernel_relocations_target_idx")
            .on("kernel_relocations", ["target_tenant_id", "state"]),
    );
}

pub(super) fn drop(plan: &mut Plan) {
    for table in [
        "kernel_flags",
        "kernel_usage_records",
        "kernel_usage_holds",
        "kernel_usage",
        "kernel_tenant_plans",
        "kernel_plans",
        "kernel_dormant_seeds",
        "kernel_backups",
        "kernel_relocations",
        "kernel_migration_runs",
        "kernel_tenant_exports",
        "kernel_tenant_moves",
        "kernel_tenant_domains",
        "kernel_tenants",
        "kernel_placements",
        "kernel_secrets",
    ] {
        plan.drop_table(table);
    }
}
