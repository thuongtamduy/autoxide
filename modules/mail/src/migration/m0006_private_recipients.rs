//! Địa chỉ thô của thư có người nhận riêng tư (`Mail::private_recipient`): không nằm trong payload job (bảng job giữ 7
//! ngày sau khi xong) mà ở bảng riêng, xoá ngay khi thư đi hay bỏ cuộc, lịch dọn hằng ngày xoá dòng sót quá 7 ngày.
//!
//! - `mail_private_recipients.id`: ID của job gửi thư (cũng là ID dòng nhật ký).
//! - Index `created_at` cho lịch dọn. Chạy trên cả SQLite và Postgres.

use autoxide_kernel::migration::prelude::*;

const TABLE: &str = "mail_private_recipients";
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
                // Địa chỉ như bên gửi đưa (`Tên <địa chỉ>` được): header `To` của thư.
                .column(schema::text("address"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        plan.create_index(Index::new(SWEEP).on(TABLE, ["created_at"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(SWEEP, TABLE);
        plan.drop_table(TABLE);
    }
}
