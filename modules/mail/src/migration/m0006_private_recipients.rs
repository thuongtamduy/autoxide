//! Thư có người nhận riêng tư (`Mail::private_recipient`, xem `crate::private`):
//!
//! - `mail_private_recipients`: cả thư (người nhận, tiêu đề, thân) ngoài payload job (bảng job giữ 7 ngày sau khi
//!   xong), theo ID job (cũng là ID dòng nhật ký); xoá khi thư đi hay bỏ cuộc. Lịch dọn duyệt theo khoá chính; xoá tài
//!   khoản xoá theo `user_id` (index).
//! - `mail_private_blocks`: dấu chặn của thư riêng tư dội cứng; ID là HMAC của địa chỉ, không mang giờ. Hết theo hạn
//!   sổ dội (index `created_at`).
//!
//! Chạy trên cả SQLite và Postgres.

use autoxide_kernel::migration::prelude::*;

const TABLE: &str = "mail_private_recipients";
const BLOCKS: &str = "mail_private_blocks";
const BLOCKS_SWEEP: &str = "mail_private_blocks_created_at_sweep_idx";
const BY_USER: &str = "mail_private_recipients_tenant_id_user_id_idx";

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
                // JSON của thư như job gửi (có người nhận `Tên <địa chỉ>`).
                .column(schema::text("mail"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        plan.create_table(
            Table::new(BLOCKS)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        plan.create_index(Index::new(BY_USER).on(TABLE, ["tenant_id", "user_id"]));
        plan.create_index(Index::new(BLOCKS_SWEEP).on(BLOCKS, ["created_at"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(BLOCKS_SWEEP, BLOCKS);
        plan.drop_index(BY_USER, TABLE);
        plan.drop_table(BLOCKS);
        plan.drop_table(TABLE);
    }
}
