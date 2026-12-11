//! Nhật ký thư theo từng người nhận: một thư có cc / bcc thành một job (một dòng nhật ký) cho mỗi người nhận.
//!
//! - `mail_messages.copy`: người nhận là `to`, `cc` hay `bcc` của thư (dòng có sẵn: `to`).
//! - `mail_messages.failure`: mã lỗi khi thư thất bại không vì máy chủ nhận (vd đính kèm không còn đọc được).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0002_message_copies"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("mail_messages").add_column(schema::string_len("copy", 10).default("to")),
        );
        plan.alter_table(
            Alter::table("mail_messages").add_column(schema::string_len_null("failure", 60)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("mail_messages").drop_column("failure"));
        plan.alter_table(Alter::table("mail_messages").drop_column("copy"));
    }
}
