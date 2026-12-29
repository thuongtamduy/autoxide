//! Drops `files_file.copied_from` and `files_attachments.lent_elsewhere`: marks that only the split and merge of tenants wrote
//! and read. A public address opens the file of the tenant it names, and a borrowed file is read while it is public.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0014_drop_split_marks"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("files_file").drop_column("copied_from"));
        plan.alter_table(Alter::table("files_attachments").drop_column("lent_elsewhere"));
    }

    // Cột trở lại trống: không còn gì ghi hay đọc dấu cũ.
    fn down(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("files_attachments").add_column(schema::boolean_null("lent_elsewhere")),
        );
        plan.alter_table(Alter::table("files_file").add_column(schema::text_null("copied_from")));
    }
}
