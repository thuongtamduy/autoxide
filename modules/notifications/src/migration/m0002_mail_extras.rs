//! Cột `notifications_messages.mail_extras`: cc, bcc, ID file đính kèm và bản chụp quyền người gọi của email gửi tay
//! (JSON, `NULL` khi không có). Dọn theo hạn và xoá tài khoản xoá cột này cùng địa chỉ.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0002_mail_extras"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("notifications_messages").add_column(schema::text_null("mail_extras")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("notifications_messages").drop_column("mail_extras"));
    }
}
