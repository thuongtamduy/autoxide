//! AI tạo và sửa trang (bước 67): mỗi yêu cầu là một lượt của lịch sử
//! trò chuyện của trang — lời yêu cầu, ai yêu cầu, kết quả (revision nháp) và revision trước đó (để hoàn
//! tác). Chạy bằng job: gọi mô hình ngoài transaction.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0029_ai_turns"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("content_ai_turns")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("entry_id"))
                // `compose` (cả trang) hay `edit` (sửa tiếp bằng JSON Patch).
                .column(schema::string_len("kind", 8))
                .column(schema::text("instruction"))
                // JSON: `id` các khối người dùng chọn để sửa (`edit`).
                .column(schema::text_null("selection"))
                // `queued`, `running`, `succeeded`, `failed`.
                .column(schema::string_len("status", 10))
                .column(schema::integer("tries"))
                .column(schema::string_len_null("error_code", 64))
                .column(schema::text_null("error_detail"))
                // Phiên bản bản nháp lúc yêu cầu: ai sửa xen giữa thì kết quả không ghi đè.
                .column(schema::timestamp_with_time_zone("base_version"))
                .column(schema::uuid_null("previous_revision_id"))
                .column(schema::uuid_null("revision_id"))
                // Người yêu cầu (ảnh chụp quyền), để job ghi nháp với đúng quyền đó.
                .column(schema::text("principal"))
                .column(schema::uuid("requested_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone_null("finished_at")),
        );
        plan.create_index(
            Index::new("content_ai_turns_entry_idx")
                .on("content_ai_turns", ["tenant_id", "entry_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("content_ai_turns");
    }
}
