//! Files kept as evidence for a record of another module (`evidence.rs`): each row is a copy with its own content
//! (`files-evidence/<id>`), so it outlives the file it was made from. Read by record (`files_evidence_record_idx`) and, when
//! a virus scan of the original ends, by file (`files_evidence_file_idx`); the hourly sweep finds the rows of every tenant
//! whose date has passed (`files_evidence_sweep_idx`). `down` drops the rows only: the stored content under
//! `files-evidence/` stays until a version that knows the folder runs again and its daily cleanup removes it.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0011_evidence"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("files_evidence")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                // Khoá bản ghi `<module>.<loại>:<id>` cần chứng cứ (hồ sơ xử lý). Chỉ giữ chuỗi, không foreign key.
                .column(schema::string_len("record", 200))
                // File gốc (có thể đã xoá hẳn): không foreign key.
                .column(schema::uuid("file_id"))
                .column(schema::string_len("name", 255))
                .column(schema::string_len("content_type", 255))
                .column(schema::big_integer("size"))
                .column(schema::string_len("sha256", 64))
                .column(schema::string_len("scan_status", 16))
                .column(schema::timestamp_with_time_zone("file_created_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                // Giữ tới lúc này; NULL: tới khi module bỏ giữ.
                .column(schema::timestamp_with_time_zone_null("held_until"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_index(
            Index::new("files_evidence_record_idx")
                .on("files_evidence", ["tenant_id", "record", "id"]),
        );
        plan.create_index(
            Index::new("files_evidence_file_idx")
                .on("files_evidence", ["tenant_id", "file_id", "id"]),
        );
        plan.create_index(
            Index::new("files_evidence_sweep_idx").on("files_evidence", ["held_until", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("files_evidence");
    }
}
