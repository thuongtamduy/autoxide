//! Gắn thư và sổ dội với tài khoản nhận, để xoá được khi tài khoản bị xoá (`auth.user_deleted` chỉ mang ID).
//!
//! - `mail_messages.user_id`: tài khoản sở hữu địa chỉ `to` của thư, do bên gửi cho biết (`Mail::to_user`); rỗng với
//!   thư tới địa chỉ không gắn tài khoản, bản cc / bcc, và dòng có sẵn.
//! - `mail_bounces.user_id`: tài khoản của thư gần nhất đã dội / bị khiếu nại ở địa chỉ đó.
//!
//! Index một phần (chỉ dòng có `user_id`): xoá và xuất theo tài khoản không quét cả bảng; dòng không gắn tài khoản
//! (đa số thư tới địa chỉ ngoài) không làm index phình. Chạy trên cả SQLite và Postgres.

use autoxide_kernel::migration::prelude::*;

const MESSAGES_USER: &str = "mail_messages_tenant_user_idx";
const BOUNCES_USER: &str = "mail_bounces_tenant_user_idx";

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0004_recipient_user"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("mail_messages").add_column(schema::uuid_null("user_id")));
        plan.alter_table(Alter::table("mail_bounces").add_column(schema::uuid_null("user_id")));
        // Xuất theo tài khoản phân lô theo `id`; xoá theo tài khoản.
        plan.create_index(
            Index::new(MESSAGES_USER)
                .on("mail_messages", ["tenant_id", "user_id", "id"])
                .filter("\"user_id\" IS NOT NULL"),
        );
        plan.create_index(
            Index::new(BOUNCES_USER)
                .on("mail_bounces", ["tenant_id", "user_id"])
                .filter("\"user_id\" IS NOT NULL"),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(BOUNCES_USER, "mail_bounces");
        plan.drop_index(MESSAGES_USER, "mail_messages");
        plan.alter_table(Alter::table("mail_bounces").drop_column("user_id"));
        plan.alter_table(Alter::table("mail_messages").drop_column("user_id"));
    }
}
