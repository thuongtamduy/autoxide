//! Bảng của module `comments` (đề bài F). Mọi bảng tên `comments_…`; ID là UUIDv7 sinh trong ứng
//! dụng; trạng thái lưu dạng chữ, kiểm trong ứng dụng. Không foreign key, kể cả trong module (và
//! không bao giờ tới bảng của module khác — đích chỉ là cặp `target_type`, `target_id`): service
//! xoá dòng con cùng transaction, nên hai database xử như nhau.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

fn index(
    plan: &mut Plan,
    table: &'static str,
    name: &'static str,
    columns: &[&'static str],
    unique: bool,
) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_comments"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("comments_comments")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("target_type", 100))
                .column(schema::string_len("target_id", 100))
                .column(schema::uuid("root_id"))
                .column(schema::uuid_null("parent_id"))
                .column(schema::uuid_null("reply_to_id"))
                .column(schema::integer("depth"))
                .column(schema::string_len("author_kind", 8))
                .column(schema::uuid_null("user_id"))
                .column(schema::string_len_null("author_name", 100))
                .column(schema::string_len_null("author_email", 320))
                .column(schema::boolean("email_verified"))
                .column(schema::text("body"))
                .column(schema::string_len("status", 16))
                .column(schema::string_len_null("hold_reason", 255))
                .column(schema::string_len_null("edit_token_hash", 64))
                .column(schema::timestamp_with_time_zone_null("edited_at"))
                .column(schema::timestamp_with_time_zone_null("published_at"))
                .column(schema::string_len_null("ip_fingerprint", 64))
                .column(schema::string_len_null("locale", 8))
                .column(schema::string_len("content_hash", 64))
                .column(schema::text("search_key"))
                .column(schema::integer("reply_count"))
                .column(schema::integer("report_count"))
                .column(schema::timestamp_with_time_zone_null("reports_held_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Bình luận gốc của một đích (cursor theo ID, lọc trạng thái).
        index(
            plan,
            "comments_comments",
            "comments_comments_thread_idx",
            &["target_type", "target_id", "depth", "status", "id"],
            false,
        );
        // Trả lời của một luồng.
        index(
            plan,
            "comments_comments",
            "comments_comments_replies_idx",
            &["root_id", "status", "id"],
            false,
        );
        // Hàng chờ duyệt.
        index(plan, "comments_comments", "comments_comments_queue_idx", &["status", "id"], false);
        // "Đã từng được duyệt" theo tài khoản; xoá theo tài khoản.
        index(
            plan,
            "comments_comments",
            "comments_comments_user_idx",
            &["user_id", "status"],
            false,
        );
        // Xuất / xoá theo email.
        index(plan, "comments_comments", "comments_comments_email_idx", &["author_email"], false);
        // Dò bài trùng.
        index(
            plan,
            "comments_comments",
            "comments_comments_hash_idx",
            &["target_type", "target_id", "content_hash", "created_at"],
            false,
        );
        // Job dọn theo thời hạn.
        index(
            plan,
            "comments_comments",
            "comments_comments_retention_idx",
            &["status", "created_at"],
            false,
        );
        index(plan, "comments_comments", "comments_comments_created_idx", &["created_at"], false);
        plan.create_table(
            Table::new("comments_targets")
                .column(schema::string_len("target_type", 100))
                .column(schema::string_len("target_id", 100))
                .column(schema::string_len("state", 16))
                .column(schema::boolean("hidden"))
                .column(schema::timestamp_with_time_zone_null("closes_at"))
                .column(schema::integer("published_count"))
                .column(schema::integer("pending_count"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["target_type", "target_id"]),
        );
        plan.create_table(
            Table::new("comments_bans")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("kind", 8))
                .column(schema::string_len("value", 320))
                .column(schema::string_len("reason", 500))
                .column(schema::timestamp_with_time_zone_null("until"))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(plan, "comments_bans", "comments_bans_value_idx", &["kind", "value"], false);
        index(plan, "comments_bans", "comments_bans_created_by_idx", &["created_by"], false);
        plan.create_table(
            Table::new("comments_reports")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("comment_id"))
                .column(schema::string_len("reporter_key", 100))
                .column(schema::uuid_null("reporter_user_id"))
                .column(schema::string_len("reason", 16))
                .column(schema::string_len_null("note", 500))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(
            plan,
            "comments_reports",
            "comments_reports_unique",
            &["comment_id", "reporter_key"],
            true,
        );
        index(plan, "comments_reports", "comments_reports_user_idx", &["reporter_user_id"], false);
        plan.create_table(
            Table::new("comments_reply_subscriptions")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("comment_id"))
                .column(schema::string_len("email", 320))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(
            plan,
            "comments_reply_subscriptions",
            "comments_reply_subscriptions_unique",
            &["comment_id", "email"],
            true,
        );
        index(
            plan,
            "comments_reply_subscriptions",
            "comments_reply_subscriptions_email_idx",
            &["email"],
            false,
        );
        plan.create_table(
            Table::new("comments_profiles")
                .column(schema::uuid("user_id").primary_key())
                .column(schema::string_len("display_name", 100))
                .column(schema::string_len("name_key", 100))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(plan, "comments_profiles", "comments_profiles_name_unique", &["name_key"], true);
    }

    fn down(&self, plan: &mut Plan) {
        for table in [
            "comments_profiles",
            "comments_reply_subscriptions",
            "comments_reports",
            "comments_bans",
            "comments_targets",
            "comments_comments",
        ] {
            plan.drop_table(table);
        }
    }
}
