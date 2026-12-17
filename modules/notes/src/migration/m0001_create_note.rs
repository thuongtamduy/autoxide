//! The one migration of the sample module `notes`: its tables in their current shape.
//!
//! A new module starts the same way: one migration that creates everything, in its final shape. Later changes are
//! new migrations next to it (`Alter::table(…)`, `plan.create_index(…)`, `plan.data(…)` for data steps).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};

const MODULE: &str = "notes";

/// Helper tables the kernel defines and this module owns.
/// `Jobs`: hàng đợi của job dọn thùng rác (`notes.purge_trash`).
const HELPERS: &[HelperTable] = &[HelperTable::Events, HelperTable::Jobs];

/// Index của ghi chú còn sống cho từng cách sắp: `(tenant_id, [owner_id,] <sort>, id)`.
const LIVE_LIST_INDEXES: &[(&str, &[&str])] = &[
    ("notes_note_live_idx", &["tenant_id", "id"]),
    ("notes_note_title_idx", &["tenant_id", "title", "id"]),
    ("notes_note_updated_idx", &["tenant_id", "updated_at", "id"]),
    ("notes_note_owner_updated_idx", &["tenant_id", "owner_id", "updated_at", "id"]),
];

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
            // Vị trí trong cây đơn vị: mọi ghi chú thuộc một đơn vị (đơn vị gốc có ID của khách).
            .column(schema::uuid("org_id"))
            // Tiêu đề đã qua `search::fold` (chữ thường, bỏ dấu), ghi cùng mỗi tiêu đề: `q` của danh sách cho cùng kết
            // quả trên SQLite và Postgres. Không index: tìm "chứa" đọc các dòng mà index phạm vi + sắp đã chọn.
            .column(schema::string("title_folded"))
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
    // Mỗi truy vấn danh sách là `tenant_id = ? [AND phạm vi] AND deleted_at IS NULL ORDER BY <sort>, id LIMIT n`. Index
    // phục vụ nó không cần sắp lại chỉ khi bắt đầu bằng các cột `=` rồi tới cột sắp, đúng thứ tự truy vấn: phạm vi cả
    // khách (quản trị) cần `(tenant_id, <sort>, id)`, phạm vi "của tôi" cần `(tenant_id, owner_id, <sort>, id)`. Thiếu
    // thì database đọc cả phạm vi rồi sắp, thời gian tăng theo cỡ bảng. Sắp `created` chính là `id` (UUIDv7).
    for (name, columns) in LIVE_LIST_INDEXES {
        plan.create_index(Index::new(*name).on("notes_note", *columns).live_only());
    }
    // Mỗi người không có hai ghi chú SỐNG cùng tên: database chặn, kể cả khi hai request ghi cùng lúc. Ghi chú trong
    // thùng rác không giữ tên (`live_only`); khôi phục khi tên đã bị lấy thì `notes.title_taken`.
    plan.create_index(
        Index::unique("notes_note_owner_title_unique")
            .on("notes_note", ["tenant_id", "owner_id", "title"])
            .live_only(),
    );
    // Thùng rác: danh sách theo phạm vi, mới nhất trước (`only_deleted`, sắp theo `id`). Thùng rác nhỏ (job dọn xoá
    // sau hạn giữ), nên một index cho cả khách là đủ, và lần quét theo `deleted_at` của job dọn cũng đọc nó.
    plan.create_index(
        Index::new("notes_note_trash_idx").on("notes_note", ["tenant_id", "id"]).trashed_only(),
    );
}
