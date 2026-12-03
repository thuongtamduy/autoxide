//! Bảng cuộc trò chuyện, tin nhắn, con trỏ đã đọc, chặn và báo vi phạm của module `conversations`
//! (bước 61). Mọi bảng mang `tenant_id` đứng đầu mọi index; không foreign key sang bảng của
//! module khác — chỉ giữ ID.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str], unique: bool) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_conversations"
    }

    fn up(&self, plan: &mut Plan) {
        let t = "conversations_threads";
        plan.create_table(
            Table::new(t)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                // Cửa hàng / gian hàng nhận cuộc trò chuyện.
                .column(schema::uuid("org_id"))
                // NULL sau khi tài khoản người mua bị xoá (ẩn danh hoá).
                .column(schema::uuid_null("customer_user_id"))
                // Bản ghi được hỏi, dạng `<kind>:<id>` (sổ đối tượng).
                .column(schema::string_len_null("subject", 300))
                .column(schema::string_len("status", 16))
                .column(schema::uuid_null("assignee_user_id"))
                // Có giá trị khi cuộc trò chuyện còn mở: mỗi người mua một cuộc mở cho mỗi
                // (nút, bản ghi). Unique trên cột NULL chạy trên cả hai database.
                .column(schema::string_len_null("open_key", 400))
                .column(schema::integer("unread_customer"))
                .column(schema::integer("unread_staff"))
                // Trả lời tự động: người mua bấm "gặp nhân viên", số lần liên tiếp.
                .column(schema::boolean("auto_reply_paused"))
                .column(schema::integer("auto_replies_in_row"))
                .column(schema::boolean("needs_agent"))
                // Phiếu hỗ trợ đã chuyển sang (module `support`).
                .column(schema::uuid_null("ticket_id"))
                // Bản nháp AI cho nhân viên và tin của người mua nó trả lời.
                .column(schema::text_null("draft_reply"))
                .column(schema::uuid_null("draft_for"))
                .column(schema::string_len_null("locale", 16))
                .column(schema::timestamp_with_time_zone("last_message_at"))
                .column(schema::timestamp_with_time_zone_null("closed_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(plan, t, "conversations_threads_open_unique", &["tenant_id", "open_key"], true);
        index(
            plan,
            t,
            "conversations_threads_org_idx",
            &["tenant_id", "org_id", "status", "id"],
            false,
        );
        index(
            plan,
            t,
            "conversations_threads_assignee_idx",
            &["tenant_id", "assignee_user_id", "status", "id"],
            false,
        );
        index(
            plan,
            t,
            "conversations_threads_customer_idx",
            &["tenant_id", "customer_user_id", "id"],
            false,
        );
        index(plan, t, "conversations_threads_last_idx", &["tenant_id", "last_message_at"], false);
        let m = "conversations_messages";
        plan.create_table(
            Table::new(m)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("thread_id"))
                // `customer` / `agent` / `system`.
                .column(schema::string_len("author_kind", 16))
                .column(schema::uuid_null("author_user_id"))
                // Chữ thuần; rỗng khi đã thu hồi hay ẩn danh hoá.
                .column(schema::text("body"))
                // Mảng JSON các ID của `media`.
                .column(schema::text("media_ids"))
                // Mã máy gửi tự sinh: gửi lại cùng mã không thêm tin thứ hai.
                .column(schema::string_len("client_id", 100))
                // Cuộc gọi mà tin hệ thống tóm tắt (gọi điện).
                .column(schema::uuid_null("call_id"))
                .column(schema::boolean("auto_reply"))
                .column(schema::timestamp_with_time_zone_null("recalled_at"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(
            plan,
            m,
            "conversations_messages_client_unique",
            &["tenant_id", "thread_id", "client_id"],
            true,
        );
        index(
            plan,
            m,
            "conversations_messages_thread_idx",
            &["tenant_id", "thread_id", "id"],
            false,
        );
        plan.create_table(
            Table::new("conversations_reads")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("thread_id"))
                .column(schema::uuid("user_id"))
                .column(schema::uuid("last_read_message_id"))
                .column(schema::timestamp_with_time_zone("read_at"))
                .primary_key(["tenant_id", "thread_id", "user_id"]),
        );
        index(
            plan,
            "conversations_reads",
            "conversations_reads_user_idx",
            &["tenant_id", "user_id"],
            false,
        );
        plan.create_table(
            Table::new("conversations_blocks")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("user_id"))
                .column(schema::string_len("reason", 500))
                .column(schema::uuid_null("blocked_by"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(
            plan,
            "conversations_blocks",
            "conversations_blocks_unique",
            &["tenant_id", "org_id", "user_id"],
            true,
        );
        index(
            plan,
            "conversations_blocks",
            "conversations_blocks_user_idx",
            &["tenant_id", "user_id"],
            false,
        );
        let r = "conversations_reports";
        plan.create_table(
            Table::new(r)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("thread_id"))
                .column(schema::uuid_null("message_id"))
                // `customer` / `agent`.
                .column(schema::string_len("reporter_kind", 16))
                .column(schema::uuid_null("reporter_user_id"))
                .column(schema::string_len("reason", 1000))
                // `open` / `resolved`.
                .column(schema::string_len("status", 16))
                .column(schema::uuid_null("resolved_by"))
                .column(schema::timestamp_with_time_zone_null("resolved_at"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(
            plan,
            r,
            "conversations_reports_org_idx",
            &["tenant_id", "org_id", "status", "id"],
            false,
        );
        index(plan, r, "conversations_reports_thread_idx", &["tenant_id", "thread_id"], false);
    }

    fn down(&self, plan: &mut Plan) {
        for table in [
            "conversations_reports",
            "conversations_blocks",
            "conversations_reads",
            "conversations_messages",
            "conversations_threads",
        ] {
            plan.drop_table(table);
        }
    }
}
