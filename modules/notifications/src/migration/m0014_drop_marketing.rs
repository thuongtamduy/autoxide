//! Bỏ nhóm tin quảng cáo (thu gọn core 09/12/2026): core không còn sổ đồng ý, nên `notifications` chỉ gửi tin bảo
//! mật và giao dịch.
//!
//! - Tin quảng cáo còn chờ (`queued` / `deferred`) chuyển thành `canceled` với `skip_reason` = `category_removed`:
//!   không còn gì kiểm đồng ý trước khi gửi.
//! - Bỏ bảng `notifications_invitations` (tin mời nhận quảng cáo chỉ gửi một lần) và các cột chỉ tin quảng cáo dùng
//!   của `notifications_messages`: `purpose` (mục đích đồng ý), `not_before` (hoãn tới khung giờ được gửi),
//!   `unsubscribe_token_hash` (link huỷ nhận). Index trạng thái dựng lại không còn `not_before`.
//!
//! `down` dựng lại bảng, cột và index đúng hình dạng cũ; dữ liệu đã bỏ thì không quay lại.

use autoxide_kernel::migration::{Alter, Index, Plan, Table, schema};

pub(crate) struct Migration;

const MESSAGES: &str = "notifications_messages";
const INVITATIONS: &str = "notifications_invitations";
const STATUS_INDEX: &str = "notifications_messages_status_idx";
const UNSUBSCRIBE_INDEX: &str = "notifications_messages_unsubscribe_idx";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0014_drop_marketing"
    }

    fn up(&self, plan: &mut Plan) {
        // migration-safety: bước thu hẹp cố ý — nhóm tin quảng cáo bị bỏ khỏi core, trước 1.0 không giữ tương thích.
        // Câu UPDATE thường, chạy như nhau trên SQLite và Postgres.
        plan.sql(format!(
            "UPDATE {MESSAGES} SET status = 'canceled', skip_reason = 'category_removed' \
             WHERE category = 'marketing' AND status IN ('queued', 'deferred')"
        ));
        // migration-safety: bỏ cố ý bảng tin mời quảng cáo (không còn tin quảng cáo), trước 1.0 không giữ tương thích.
        plan.drop_table(INVITATIONS);
        // SQLite không bỏ được cột còn nằm trong index: bỏ index trước.
        plan.drop_index(STATUS_INDEX, MESSAGES);
        plan.drop_index(UNSUBSCRIBE_INDEX, MESSAGES);
        // SQLite chỉ bỏ được một cột mỗi câu `ALTER TABLE`.
        for column in ["purpose", "not_before", "unsubscribe_token_hash"] {
            // migration-safety: bỏ cố ý cột chỉ tin quảng cáo dùng, trước 1.0 không giữ tương thích.
            plan.alter_table(Alter::table(MESSAGES).drop_column(column));
        }
        plan.create_index(Index::new(STATUS_INDEX).on(MESSAGES, ["tenant_id", "status"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(STATUS_INDEX, MESSAGES);
        plan.alter_table(
            Alter::table(MESSAGES).add_column(schema::string_len("purpose", 64).default("")),
        );
        plan.alter_table(
            Alter::table(MESSAGES).add_column(schema::timestamp_with_time_zone_null("not_before")),
        );
        plan.alter_table(
            Alter::table(MESSAGES)
                .add_column(schema::string_len_null("unsubscribe_token_hash", 64)),
        );
        plan.create_index(
            Index::new(STATUS_INDEX).on(MESSAGES, ["tenant_id", "status", "not_before"]),
        );
        plan.create_index(
            Index::new(UNSUBSCRIBE_INDEX).on(MESSAGES, ["tenant_id", "unsubscribe_token_hash"]),
        );
        plan.create_table(
            Table::new(INVITATIONS)
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("channel", 16))
                .column(schema::string_len("subject_key", 64))
                .column(schema::timestamp_with_time_zone("sent_at"))
                .primary_key(["tenant_id", "channel", "subject_key"]),
        );
    }
}
