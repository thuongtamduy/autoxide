//! Attachments: a file linked to a record of another module (`files_attachments`, see `attachments.rs`). The key is
//! `(tenant, record, file)`, so one file is linked to a record once; it also pages the files of one record by file id.
//! A second index finds the records of one file (deleting a file for good, keeping it when its uploader's account is
//! deleted).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0005_attachments"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("files_attachments")
                .column(schema::uuid("tenant_id"))
                // Khoá bản ghi `<module>.<loại>:<id>` của module khác. Chỉ giữ chuỗi, không foreign key xuyên module.
                .column(schema::string_len("record", 200))
                // File được gắn (ID của `files_file`, cùng module).
                .column(schema::uuid("file_id"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "record", "file_id"]),
        );
        plan.create_index(
            Index::new("files_attachments_file_idx")
                .on("files_attachments", ["tenant_id", "file_id", "record"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("files_attachments");
    }
}
