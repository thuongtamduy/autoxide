//! A file copied by a split of version 0.9 (no longer read): `copied_from` on `files_file` names the tenants that kept their own, so
//! that an address such a tenant gave out never opens this copy once its own file is gone. Read with the row, by primary key: no index.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0008_copied_files"
    }

    // Cột cho phép NULL, không giá trị mặc định: chưa file nào là bản chép; cả hai database thêm cột tại chỗ.
    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("files_file").add_column(schema::text_null("copied_from")));
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("files_file").drop_column("copied_from"));
    }
}
