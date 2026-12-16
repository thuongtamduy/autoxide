//! Mã thư (`Message-ID`) trên từng dòng nhật ký: phản hồi của nhà cung cấp (dội, khiếu nại) nêu `Message-ID` của thư thì
//! gán được về đúng khách và đúng thư, kể cả khi mọi khách gửi qua máy chủ SMTP chung của server.
//!
//! - `mail_messages.message_id`: phần UUID của `Message-ID` chung của mọi bản (to / cc / bcc) của một thư; rỗng với dòng
//!   có sẵn (thư gửi trước bản này không gán theo thư được, chỉ theo địa chỉ như trước).
//! - Index một phần (chỉ dòng có `message_id`), bắt đầu bằng `tenant_id`: tra một thư trong khách không quét bảng; dòng
//!   cũ không làm index phình. Chạy trên cả SQLite và Postgres.

use autoxide_kernel::migration::prelude::*;

const MESSAGES_MESSAGE: &str = "mail_messages_tenant_message_idx";

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0005_message_id"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("mail_messages").add_column(schema::uuid_null("message_id")));
        plan.create_index(
            Index::new(MESSAGES_MESSAGE)
                .on("mail_messages", ["tenant_id", "message_id"])
                .filter("\"message_id\" IS NOT NULL"),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(MESSAGES_MESSAGE, "mail_messages");
        plan.alter_table(Alter::table("mail_messages").drop_column("message_id"));
    }
}
