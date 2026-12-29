//! Marks on a link of `files_attachments` (`attachments.rs`): `kept`, the owning module needs the file, so nobody
//! deletes it while the link stands (`keep.rs`); `borrowed`, the file was attached only because it was public;
//! `lent_elsewhere`, it was borrowed at the tenant a split of version 0.9 took the record from (no longer read). Links are read by record
//! or by file id: no new index is needed.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0010_kept_and_borrowed_files"
    }

    // Các cột cho phép NULL (NULL là "không"), không giá trị mặc định: liên kết đã có đều do người xem được file gắn và chưa
    // ai đánh dấu phải giữ; cả hai database thêm cột tại chỗ.
    fn up(&self, plan: &mut Plan) {
        for column in ["kept", "borrowed", "lent_elsewhere"] {
            let added = schema::boolean_null(column);
            plan.alter_table(Alter::table("files_attachments").add_column(added));
        }
    }

    fn down(&self, plan: &mut Plan) {
        for column in ["lent_elsewhere", "borrowed", "kept"] {
            plan.alter_table(Alter::table("files_attachments").drop_column(column));
        }
    }
}
