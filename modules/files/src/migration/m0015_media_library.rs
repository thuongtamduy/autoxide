//! What a picture library needs: `alt_text` and `labels` on `files_file` (labels one per line, sorted; `NULL`: none),
//! `files_labels`, the same labels one row each, to find the files of a label and to list the labels in use; `measured` on
//! `files_file`, whether the server has looked for the width and height of the file (`NULL`: not yet, true of every file
//! stored before; `false`: it could not read the content and tries again at `measure_again_at`), with the partial indexes the
//! hourly job finds those files by; and the index that pages the records of one
//! file by when it was attached.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0015_media_library"
    }

    // Mọi cột cho phép NULL, không giá trị mặc định: cả hai database thêm cột tại chỗ. Kích thước của ảnh đã có do job mỗi giờ
    // đọc dần (`dimensions/backfill.rs`), không đọc nội dung nào lúc nâng cấp.
    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("files_file").add_column(schema::text_null("alt_text")));
        plan.alter_table(Alter::table("files_file").add_column(schema::text_null("labels")));
        plan.alter_table(Alter::table("files_file").add_column(schema::boolean_null("measured")));
        plan.create_index(
            Index::new("files_file_unmeasured_sweep_idx")
                .on("files_file", ["id"])
                .filter("\"measured\" IS NULL"),
        );
        let again = schema::timestamp_with_time_zone_null("measure_again_at");
        plan.alter_table(Alter::table("files_file").add_column(again));
        plan.create_index(
            Index::new("files_file_measure_again_sweep_idx")
                .on("files_file", ["measure_again_at", "id"])
                .filter("\"measure_again_at\" IS NOT NULL"),
        );
        plan.create_table(
            Table::new("files_labels")
                .column(schema::uuid("tenant_id"))
                // File mang nhãn (ID của `files_file`, cùng module).
                .column(schema::uuid("file_id"))
                .column(schema::string_len("label", 50))
                .primary_key(["tenant_id", "file_id", "label"]),
        );
        // File của một nhãn; nhóm theo nhãn cho danh sách nhãn đang dùng.
        plan.create_index(
            Index::new("files_labels_label_idx")
                .on("files_labels", ["tenant_id", "label", "file_id"]),
        );
        plan.create_index(
            Index::new("files_attachments_file_time_idx")
                .on("files_attachments", ["tenant_id", "file_id", "created_at"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("files_attachments_file_time_idx", "files_attachments");
        plan.drop_table("files_labels");
        plan.drop_index("files_file_measure_again_sweep_idx", "files_file");
        plan.alter_table(Alter::table("files_file").drop_column("measure_again_at"));
        plan.drop_index("files_file_unmeasured_sweep_idx", "files_file");
        plan.alter_table(Alter::table("files_file").drop_column("measured"));
        plan.alter_table(Alter::table("files_file").drop_column("labels"));
        plan.alter_table(Alter::table("files_file").drop_column("alt_text"));
    }
}
