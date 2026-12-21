//! Public files: `published_at` on `files_file` marks a file anyone may download at its stable public address
//! (`GET /api/v1/files/public/{token}`, see `public.rs`); `NULL` means not public. The address is looked up by the
//! file's primary key, so no index is needed.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0006_public_files"
    }

    // Cột cho phép NULL, không giá trị mặc định: file đã có không công khai; cả hai database thêm cột tại chỗ.
    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("files_file")
                .add_column(schema::timestamp_with_time_zone_null("published_at")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("files_file").drop_column("published_at"));
    }
}
