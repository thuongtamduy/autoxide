//! The one migration of the sample module `notes`: its tables in their current shape.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};

const MODULE: &str = "notes";

/// Helper tables the kernel defines and this module owns.
/// `Jobs`: hàng đợi của job dọn thùng rác (`notes.purge_trash`).
const HELPERS: &[HelperTable] = &[HelperTable::Events, HelperTable::Jobs];

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_note"
    }

    fn up(&self, plan: &mut Plan) {
        create_tables(plan);
        helper_tables(plan, MODULE, HELPERS);
        autoxide_kernel::unstable::sync::create_table(plan, MODULE);
    }

    fn down(&self, plan: &mut Plan) {
        autoxide_kernel::unstable::sync::drop_table(plan, MODULE);
        drop_helper_tables(plan, MODULE, HELPERS);
        plan.drop_table("notes_note");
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
            .column(schema::uuid_null("org_id"))
            // Thùng rác: `deleted_at`, `deleted_by` (record khai `soft_delete`).
            .soft_delete(),
    );
    // Danh sách theo nhánh: `org_id IN (nhánh)` rồi sắp theo `id`; chỉ ghi chú còn sống (`live_only`), đúng điều
    // kiện mọi truy vấn mặc định thêm.
    plan.create_index(
        Index::new("notes_note_org_idx")
            .on("notes_note", ["tenant_id", "org_id", "id"])
            .live_only(),
    );
    // Danh sách ghi chú của một người, phân trang theo ID.
    plan.create_index(
        Index::new("notes_note_owner_idx")
            .on("notes_note", ["tenant_id", "owner_id", "id"])
            .live_only(),
    );
    // Mỗi người không có hai ghi chú SỐNG cùng tên: database chặn, kể cả khi hai request ghi cùng lúc. Ghi chú trong
    // thùng rác không giữ tên (`live_only`); khôi phục khi tên đã bị lấy thì `notes.title_taken`.
    plan.create_index(
        Index::unique("notes_note_owner_title_unique")
            .on("notes_note", ["tenant_id", "owner_id", "title"])
            .live_only(),
    );
    // Thùng rác: danh sách theo ID (`only_deleted`) và job dọn quét theo `deleted_at`. Thùng rác nhỏ (dọn sau hạn
    // giữ), nên một index cho cả hai.
    plan.create_index(
        Index::new("notes_note_trash_idx")
            .on("notes_note", ["tenant_id", "id", "deleted_at"])
            .trashed_only(),
    );
}
