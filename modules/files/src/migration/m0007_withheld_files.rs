//! Hiding the files of a record (`takedown.rs`): `hidden` on `files_attachments` says that the owning module hid this file
//! at this record (`record`: with the whole record, `file`: named), `withheld_at` on `files_file` that nobody may
//! download the file without signing in for now. Links are read by record or by file id, files by primary key: no new
//! index is needed.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0007_withheld_files"
    }

    // Hai cột cho phép NULL, không giá trị mặc định: chưa bản ghi nào bị ẩn; cả hai database thêm cột tại chỗ.
    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("files_attachments").add_column(schema::string_len_null("hidden", 10)),
        );
        plan.alter_table(
            Alter::table("files_file")
                .add_column(schema::timestamp_with_time_zone_null("withheld_at")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("files_file").drop_column("withheld_at"));
        plan.alter_table(Alter::table("files_attachments").drop_column("hidden"));
    }
}
