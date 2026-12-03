//! Bảng `notes_note`. Mọi bảng của module `notes` tên `notes_…`.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_note"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("notes_note")
                .column(schema::pk_uuid("id"))
                // Chủ ghi chú: chỉ giữ ID người dùng, không foreign key sang `auth`.
                .column(schema::uuid("owner_id"))
                .column(schema::string_len("title", 200))
                .column(schema::text("body"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Mỗi người không có hai ghi chú cùng tên: database chặn, kể cả khi hai request
        // ghi cùng lúc. Index này cũng phục vụ tìm theo chủ.
        plan.create_index(
            Index::unique("notes_note_owner_title_unique").on("notes_note", ["owner_id", "title"]),
        );
        // Danh sách ghi chú của một người, phân trang theo ID.
        plan.create_index(Index::new("notes_note_owner_idx").on("notes_note", ["owner_id", "id"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("notes_note");
    }
}
