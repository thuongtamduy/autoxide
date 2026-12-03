//! Ghi chú thuộc một nút của cây tổ chức (bước 34 mục 2): `org_id`, ghi chú cũ ở nút gốc
//! (= ID của khách). Cột NULL được ở database, điền ngay ở đây và service luôn ghi.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Index, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0006_org"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("notes_note").add_column(schema::uuid_null("org_id")));
        plan.sql("UPDATE notes_note SET org_id = tenant_id");
        // Danh sách theo nhánh: `org_id IN (nhánh)` rồi sắp theo `id`.
        plan.create_index(
            Index::new("notes_note_org_idx").on("notes_note", ["tenant_id", "org_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("notes_note_org_idx", "notes_note");
        plan.alter_table(Alter::table("notes_note").drop_column("org_id"));
    }
}
