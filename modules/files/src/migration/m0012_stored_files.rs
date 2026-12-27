//! Files a module stores itself (`stored.rs`): `files_file.expires_at`, when the file is deleted for good on its own
//! (`NULL`: never), found by the hourly sweep of every tenant through a partial index; and
//! `files_attachments.stored_key`, the module's own name for the file on its record, so that a repeated call finds the file
//! instead of storing another. It is looked up within one record, through the primary key.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0012_stored_files"
    }

    // Cột cho phép NULL, không giá trị mặc định: cả hai database thêm cột tại chỗ, dòng cũ không đổi.
    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("files_file")
                .add_column(schema::timestamp_with_time_zone_null("expires_at")),
        );
        plan.create_index(
            Index::new("files_file_expiry_sweep_idx")
                .on("files_file", ["expires_at", "id"])
                .filter("\"expires_at\" IS NOT NULL"),
        );
        plan.alter_table(
            Alter::table("files_attachments")
                .add_column(schema::string_len_null("stored_key", 100)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("files_attachments").drop_column("stored_key"));
        plan.drop_index("files_file_expiry_sweep_idx", "files_file");
        plan.alter_table(Alter::table("files_file").drop_column("expires_at"));
    }
}
