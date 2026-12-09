//! The one migration of the sample module `notes`: its tables in their current shape.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};

const MODULE: &str = "notes";

/// Helper tables the kernel defines and this module owns.
const HELPERS: &[HelperTable] = &[HelperTable::Events];

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_notes"
    }

    fn up(&self, plan: &mut Plan) {
        create_tables(plan);
        helper_tables(plan, MODULE, HELPERS);
        autoxide_kernel::unstable::sync::create_table(plan, MODULE);
    }

    fn down(&self, plan: &mut Plan) {
        autoxide_kernel::unstable::sync::drop_table(plan, MODULE);
        drop_helper_tables(plan, MODULE, HELPERS);
        for table in ["notes_note"] {
            plan.drop_table(table);
        }
    }
}

fn create_tables(plan: &mut Plan) {
    plan.create_table(
        Table::new("notes_note")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            // Chủ ghi chú: chỉ giữ ID người dùng, không foreign key sang `auth`.
            .column(schema::uuid("owner_id"))
            .column(schema::string_len("title", 200))
            .column(schema::text("body"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .column(schema::uuid_null("org_id")),
    );
    // Danh sách theo nhánh: `org_id IN (nhánh)` rồi sắp theo `id`.
    plan.create_index(
        Index::new("notes_note_org_idx").on("notes_note", ["tenant_id", "org_id", "id"]),
    );
    // Danh sách ghi chú của một người, phân trang theo ID.
    plan.create_index(
        Index::new("notes_note_owner_idx").on("notes_note", ["tenant_id", "owner_id", "id"]),
    );
    // Mỗi người không có hai ghi chú cùng tên: database chặn, kể cả khi hai request
    // ghi cùng lúc. Index này cũng phục vụ tìm theo chủ.
    plan.create_index(
        Index::unique("notes_note_owner_title_unique")
            .on("notes_note", ["tenant_id", "owner_id", "title"]),
    );
}
