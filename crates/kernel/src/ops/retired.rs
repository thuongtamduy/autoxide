//! Migrations of kernel features that were removed: the tables they created stay in the migration history (a
//! database that already ran them must see the same names), and [`DropRetiredTables`] removes the tables and
//! columns no code reads any more.
//!
//! Removed features: gap-free sequences (`kernel_sequences`), reason lists (`kernel_reason_codes`), tags
//! (`kernel_tags`, `kernel_record_tags`), tenant text overrides (`kernel_text_overrides`), custom fields
//! (`kernel_custom_fields`), list export files of tracked jobs (`kernel_job_runs.file_*`) and pushing sandbox
//! records to the real tenant (`kernel_sandbox_links.promoted_*`).

// Vì sao giữ các migration "tạo" cũ thay vì xoá: database đã chạy chúng có tên trong bảng lịch sử migration; bỏ tên
// khỏi danh sách thì migrator thấy lịch sử lạ. Bảng thì xoá ở migration mới (`DropRetiredTables`), `down` dựng lại
// đúng như cũ nên quay lui được.

use crate::migration::schema;
use crate::migration::{Alter, Index, Migration, Plan, Table};

const SEQUENCES: &str = "kernel_sequences";
const REASON_CODES: &str = "kernel_reason_codes";
const TAGS: &str = "kernel_tags";
const RECORD_TAGS: &str = "kernel_record_tags";
const TEXT_OVERRIDES: &str = "kernel_text_overrides";
const CUSTOM_FIELDS: &str = "kernel_custom_fields";
const JOB_RUNS: &str = "kernel_job_runs";
const SANDBOX_LINKS: &str = "kernel_sandbox_links";

/// Created `kernel_sequences` (gap-free sequences, removed).
pub(crate) struct CreateSequences;

impl Migration for CreateSequences {
    fn name(&self) -> &'static str {
        "m0016_create_sequences"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(SEQUENCES)
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("scope", 200))
                .column(schema::big_integer("last_value"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "scope"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(SEQUENCES);
    }
}

/// Created `kernel_reason_codes` (reason lists, removed).
pub(crate) struct CreateReasonCodes;

impl Migration for CreateReasonCodes {
    fn name(&self) -> &'static str {
        "m0025_create_reason_codes"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(REASON_CODES)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("list", 128))
                .column(schema::string_len("code", 64))
                .column(schema::text("labels"))
                .column(schema::boolean("active"))
                .column(schema::integer("position"))
                .column(schema::boolean("builtin"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_index(
            Index::unique("kernel_reason_codes_code")
                .on(REASON_CODES, ["tenant_id", "list", "code"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(REASON_CODES);
    }
}

/// Created `kernel_tags` and `kernel_record_tags` (tags, removed).
pub(crate) struct CreateTags;

impl Migration for CreateTags {
    fn name(&self) -> &'static str {
        "m0027_create_tags"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(TAGS)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("name", 200))
                .column(schema::string_len("normalized", 200))
                .column(schema::string_len("color", 16))
                .column(schema::string_len_null("description", 500))
                .column(schema::uuid("created_by"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        plan.create_index(
            Index::unique("kernel_tags_normalized").on(TAGS, ["tenant_id", "normalized"]),
        );
        plan.create_table(
            Table::new(RECORD_TAGS)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("kind", 128))
                .column(schema::string_len("record_id", 200))
                .column(schema::uuid_null("record_uuid"))
                .column(schema::uuid("tag_id"))
                .column(schema::uuid("created_by"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        plan.create_index(
            Index::unique("kernel_record_tags_record")
                .on(RECORD_TAGS, ["tenant_id", "kind", "record_id", "tag_id"]),
        );
        plan.create_index(
            Index::new("kernel_record_tags_tag_idx")
                .on(RECORD_TAGS, ["tenant_id", "tag_id", "kind", "record_uuid"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(RECORD_TAGS);
        plan.drop_table(TAGS);
    }
}

/// Created `kernel_text_overrides` (tenant text overrides, removed).
pub(crate) struct CreateTextOverrides;

impl Migration for CreateTextOverrides {
    fn name(&self) -> &'static str {
        "m0028_create_text_overrides"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(TEXT_OVERRIDES)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("locale", 16))
                .column(schema::string_len("key", 200))
                .column(schema::string_len("text", 2000))
                .column(schema::uuid("updated_by"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_index(
            Index::unique("kernel_text_overrides_key")
                .on(TEXT_OVERRIDES, ["tenant_id", "locale", "key"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(TEXT_OVERRIDES);
    }
}

/// Created `kernel_custom_fields` (custom fields, removed).
pub(crate) struct CreateCustomFields;

impl Migration for CreateCustomFields {
    fn name(&self) -> &'static str {
        "m0029_create_custom_fields"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(CUSTOM_FIELDS)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("target", 128))
                .column(schema::string_len("key", 64))
                .column(schema::string_len("data_type", 16))
                .column(schema::text("labels"))
                .column(schema::text("help"))
                .column(schema::boolean("required"))
                .column(schema::text("options"))
                .column(schema::integer_null("scale"))
                .column(schema::string_len_null("min_value", 64))
                .column(schema::string_len_null("max_value", 64))
                .column(schema::string_len_null("reference_kind", 128))
                .column(schema::text_null("default_value"))
                .column(schema::string_len("visibility", 16))
                .column(schema::boolean("filterable"))
                .column(schema::boolean("personal_data"))
                .column(schema::integer("position"))
                .column(schema::boolean("active"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_index(
            Index::unique("kernel_custom_fields_key")
                .on(CUSTOM_FIELDS, ["tenant_id", "target", "key"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(CUSTOM_FIELDS);
    }
}

/// Paged-list indexes of `kernel_custom_fields`, added by `m0042_list_page_indexes_kernel`.
const CUSTOM_FIELD_INDEXES: [(&str, &[&str]); 2] = [
    ("kernel_custom_fields_page_idx", &["tenant_id", "position", "id"]),
    ("kernel_custom_fields_target_page_idx", &["tenant_id", "target", "position", "id"]),
];

/// Drops the tables and columns of the removed kernel features (tenant level, every data database). `down`
/// recreates them empty, as the migrations that created them left them: their data does not come back.
pub(crate) struct DropRetiredTables;

impl Migration for DropRetiredTables {
    fn name(&self) -> &'static str {
        "k0013_drop_retired_tables"
    }

    // Không đánh dấu `irreversible`: lùi qua được (dựng lại bảng rỗng), vì làm rỗng một database (khôi phục backup,
    // `autoxide copy`) cũng đi bằng đường lùi migration. Dữ liệu mất không ai cần: không module nào trong binary dùng
    // các tính năng đã gỡ (kể cả dãy số `kernel_sequences`).

    fn up(&self, plan: &mut Plan) {
        // Xoá bảng thì index của bảng đi theo, trên cả hai database.
        for table in [CUSTOM_FIELDS, TEXT_OVERRIDES, RECORD_TAGS, TAGS, REASON_CODES, SEQUENCES] {
            // migration-safety: bỏ cố ý bảng của tính năng đã gỡ khỏi kernel, trước 1.0 không giữ tương thích.
            plan.drop_table(table);
        }
        // Cột có index: xoá index trước (SQLite không xoá cột còn nằm trong index).
        plan.drop_index("kernel_job_runs_file_sweep_idx", JOB_RUNS);
        // SQLite chỉ nhận một cột mỗi câu `ALTER TABLE`.
        for column in ["file_expires_at", "file_size", "file_name"] {
            // migration-safety: bỏ cố ý cột file của job (bản xuất danh sách đã gỡ), trước 1.0 không giữ tương thích.
            plan.alter_table(Alter::table(JOB_RUNS).drop_column(column));
        }
        for column in ["promoted_fingerprint", "promoted_id"] {
            // migration-safety: bỏ cố ý cột "đẩy về khách thật" của sandbox (đã gỡ), trước 1.0 không giữ tương thích.
            plan.alter_table(Alter::table(SANDBOX_LINKS).drop_column(column));
        }
    }

    fn down(&self, plan: &mut Plan) {
        for column in
            [schema::uuid_null("promoted_id"), schema::string_len_null("promoted_fingerprint", 64)]
        {
            plan.alter_table(Alter::table(SANDBOX_LINKS).add_column(column));
        }
        for column in [
            schema::string_len_null("file_name", 200),
            schema::big_integer_null("file_size"),
            schema::timestamp_with_time_zone_null("file_expires_at"),
        ] {
            plan.alter_table(Alter::table(JOB_RUNS).add_column(column));
        }
        plan.create_index(
            Index::new("kernel_job_runs_file_sweep_idx").on(JOB_RUNS, ["file_expires_at"]),
        );
        CreateSequences.up(plan);
        CreateReasonCodes.up(plan);
        CreateTags.up(plan);
        CreateTextOverrides.up(plan);
        CreateCustomFields.up(plan);
        for (name, columns) in CUSTOM_FIELD_INDEXES {
            plan.create_index(Index::new(name).on(CUSTOM_FIELDS, columns.iter().copied()));
        }
    }
}
