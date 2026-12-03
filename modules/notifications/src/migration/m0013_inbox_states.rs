//! Hộp thư có lý do nhận và trạng thái xong / lưu (bước 52 mục 4). Bộ lọc đã lưu dùng saved view của kernel.
//!
//! - `notifications_messages.reason`, `notifications_inbox.reason`: lý do nhận (`api::Reason`). Dòng có sẵn được
//!   điền theo nhóm của loại tin: `security` → `security`, `marketing` → `subscribed`, còn lại `activity`.
//! - `notifications_inbox.done` / `done_at` / `saved`: trạng thái của người nhận. Index (`tenant_id`, `user_id`,
//!   `done`, `id`) và (`tenant_id`, `user_id`, `saved`, `id`) khớp đúng bộ lọc + thứ tự của danh sách; index
//!   (`done_at`) cho job dọn tin xong quét cả database (`…_sweep_idx`).
//!
//! Chỉ thêm cột (có mặc định) và index: bản đang chạy không đọc cột mới nên không bị phá.

use autoxide_kernel::migration::{Alter, Index, Plan, schema};

pub(crate) struct Migration;

const INBOX: &str = "notifications_inbox";
const MESSAGES: &str = "notifications_messages";

/// `(bảng, tên index, cột)` thêm vào bảng có sẵn.
const INDEXES: [(&str, &str, &[&str]); 3] = [
    (INBOX, "notifications_inbox_done_page_idx", &["tenant_id", "user_id", "done", "id"]),
    (INBOX, "notifications_inbox_saved_page_idx", &["tenant_id", "user_id", "saved", "id"]),
    (INBOX, "notifications_inbox_done_sweep_idx", &["done_at"]),
];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0013_inbox_states"
    }

    fn up(&self, plan: &mut Plan) {
        // SQLite chỉ thêm được một cột mỗi câu `ALTER TABLE`.
        for table in [MESSAGES, INBOX] {
            plan.alter_table(
                Alter::table(table)
                    .add_column(schema::string_len("reason", 32).default("activity")),
            );
            // Câu UPDATE thường, chạy như nhau trên SQLite và Postgres.
            plan.sql(format!(
                "UPDATE {table} SET reason = CASE category WHEN 'security' THEN 'security' \
                 WHEN 'marketing' THEN 'subscribed' ELSE 'activity' END"
            ));
        }
        plan.alter_table(Alter::table(INBOX).add_column(schema::boolean("done").default(false)));
        plan.alter_table(
            Alter::table(INBOX).add_column(schema::timestamp_with_time_zone_null("done_at")),
        );
        plan.alter_table(Alter::table(INBOX).add_column(schema::boolean("saved").default(false)));
        for (table, name, columns) in INDEXES {
            plan.create_index(Index::new(name).on(table, columns));
        }
    }

    fn down(&self, plan: &mut Plan) {
        // SQLite không bỏ được cột còn nằm trong index: bỏ index trước.
        for (table, name, _) in INDEXES {
            plan.drop_index(name, table);
        }
        for (table, column) in [
            (INBOX, "saved"),
            (INBOX, "done_at"),
            (INBOX, "done"),
            (INBOX, "reason"),
            (MESSAGES, "reason"),
        ] {
            plan.alter_table(Alter::table(table).drop_column(column));
        }
    }
}
