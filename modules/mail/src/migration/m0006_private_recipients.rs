//! Thư có người nhận riêng tư (`Mail::private_recipient`, xem `crate::private`):
//!
//! - `mail_private_recipients`: nhật ký riêng của thư riêng tư (trạng thái, mã thư, mã băm, tài khoản nhận) và cả thư
//!   (người nhận, tiêu đề, thân) khi còn chờ gửi, theo ID job; không vào bản xuất dữ liệu khách. Phản hồi dội tìm theo
//!   `(tenant_id, message_id)`; xoá tài khoản theo `(tenant_id, user_id)`; lịch dọn theo `created_at` (lần xoá
//!   trắng thư theo trạng thái / `updated_at` chỉ chạm dòng còn thư — ít).
//! - `mail_private_blocks`: dấu chặn của thư riêng tư dội cứng; ID là HMAC của địa chỉ, không mang giờ. Đếm lần dội
//!   như sổ dội (`strikes`, `last_strike_at`: chặn khi đủ `AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT`). Hết theo hạn sổ dội tính
//!   từ lần dội cuối (index `created_at`).
//!
//! Chạy trên cả SQLite và Postgres.

use autoxide_kernel::migration::prelude::*;

const TABLE: &str = "mail_private_recipients";
const BLOCKS: &str = "mail_private_blocks";
const BLOCKS_SWEEP: &str = "mail_private_blocks_created_at_sweep_idx";
const BY_USER: &str = "mail_private_recipients_tenant_id_user_id_idx";
const BY_MESSAGE: &str = "mail_private_recipients_tenant_id_message_id_idx";
const SWEEP: &str = "mail_private_recipients_created_at_sweep_idx";

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0006_private_recipients"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(TABLE)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                // Tài khoản nhận (`Mail::to_user`), nếu bên gửi nêu.
                .column(schema::uuid_null("user_id"))
                .column(schema::uuid("message_id"))
                .column(schema::text("recipient_hash"))
                .column(schema::string_len("status", 16))
                .column(schema::string_len_null("failure", 100))
                // JSON của thư như job gửi (có người nhận `Tên <địa chỉ>`); rỗng khi xong.
                .column(schema::text("mail"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_table(
            Table::new(BLOCKS)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::integer("strikes"))
                .column(schema::timestamp_with_time_zone("last_strike_at"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        plan.create_index(Index::new(BY_USER).on(TABLE, ["tenant_id", "user_id"]));
        plan.create_index(Index::new(BY_MESSAGE).on(TABLE, ["tenant_id", "message_id"]));
        plan.create_index(Index::new(SWEEP).on(TABLE, ["created_at"]));
        plan.create_index(Index::new(BLOCKS_SWEEP).on(BLOCKS, ["created_at"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(BLOCKS_SWEEP, BLOCKS);
        plan.drop_index(SWEEP, TABLE);
        plan.drop_index(BY_MESSAGE, TABLE);
        plan.drop_index(BY_USER, TABLE);
        plan.drop_table(BLOCKS);
        plan.drop_table(TABLE);
    }
}
