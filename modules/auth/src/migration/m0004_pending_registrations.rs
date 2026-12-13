//! Self-registered accounts whose email is not confirmed yet: one row per account, removed once the email is verified
//! (or the account is deleted). Drives the clean-up of abandoned sign-ups and what such an account may do before.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0004_pending_registrations"
    }

    fn up(&self, plan: &mut Plan) {
        // Một dòng cho mỗi tài khoản tự đăng ký chưa xác minh email; xoá tài khoản thì dòng đi theo (cùng module).
        plan.create_table(
            Table::new("auth_pending_registration")
                .column(schema::uuid("tenant_id"))
                .column(schema::pk_uuid("user_id"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .foreign_key(
                    ForeignKey::new("auth_pending_registration_user_fk")
                        .from("auth_pending_registration", ["user_id"])
                        .to("auth_user", ["id"])
                        .on_delete(ForeignKeyAction::Cascade),
                ),
        );
        // Job dọn quét mọi khách theo tuổi của dòng.
        plan.create_index(
            Index::new("auth_pending_registration_created_sweep_idx")
                .on("auth_pending_registration", ["created_at"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("auth_pending_registration_created_sweep_idx", "auth_pending_registration");
        plan.drop_table("auth_pending_registration");
    }
}
