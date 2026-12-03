//! Bảng `audit_entry`: mỗi dòng là một event đã xảy ra. Chỉ thêm, không sửa, không xoá.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_entry"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("audit_entry")
                // Chính ID của event (UUIDv7, sinh lúc xảy ra): sắp theo ID là sắp
                // theo thời gian, và event giao lại không tạo dòng trùng.
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("module", 64))
                .column(schema::string_len("action", 128))
                .column(schema::uuid_null("actor_user_id"))
                .column(schema::uuid_null("actor_api_key_id"))
                .column(schema::string_len_null("subject", 200))
                // JSON dạng chữ (chạy giống nhau trên hai database).
                .column(schema::text_null("before"))
                .column(schema::text_null("after"))
                .column(schema::text_null("details"))
                .column(schema::timestamp_with_time_zone("occurred_at"))
                .column(schema::timestamp_with_time_zone("recorded_at")),
        );
        // Lọc theo người làm, theo bản ghi, theo loại việc — kèm ID để phân trang.
        for (name, column) in [
            ("audit_entry_actor_idx", "actor_user_id"),
            ("audit_entry_subject_idx", "subject"),
            ("audit_entry_action_idx", "action"),
        ] {
            plan.create_index(Index::new(name).on("audit_entry", [column, "id"]));
        }
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("audit_entry");
    }
}
