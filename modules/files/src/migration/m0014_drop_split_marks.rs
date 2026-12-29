//! Drops the marks a split of version 0.9 left, which nothing reads any more: `files_file.copied_from` and
//! `files_attachments.lent_elsewhere`.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0014_drop_split_marks"
    }

    fn up(&self, plan: &mut Plan) {
        // migration-safety: bản này đòi dừng mọi máy chủ 0.9 trước khi nâng cấp, nên không bản cũ nào còn đọc hai cột.
        plan.alter_table(Alter::table("files_file").drop_column("copied_from"));
        // migration-safety: như trên.
        plan.alter_table(Alter::table("files_attachments").drop_column("lent_elsewhere"));
    }

    // Cột trở lại rỗng (NULL là "không phải bản chép", "không mượn ở khách khác").
    fn down(&self, plan: &mut Plan) {
        let lent = schema::boolean_null("lent_elsewhere");
        plan.alter_table(Alter::table("files_attachments").add_column(lent));
        plan.alter_table(Alter::table("files_file").add_column(schema::text_null("copied_from")));
    }
}
