//! Count consecutive wrong second-factor codes per account on its `auth_totp` row, and the time checks resume.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0002_totp_failures"
    }

    // Mỗi cột một câu `ALTER`: SQLite chỉ nhận một thay đổi mỗi câu.
    fn up(&self, plan: &mut Plan) {
        // Số lần nhập sai liên tiếp (mã TOTP hay recovery code, mọi đường: đăng nhập, xác nhận lại, tắt MFA…);
        // đúng một lần thì về 0.
        plan.alter_table(
            Alter::table("auth_totp").add_column(schema::integer("failed_attempts").default(0)),
        );
        // Sai quá ngưỡng: không kiểm mã nào của tài khoản tới lúc này (backoff tăng dần).
        plan.alter_table(
            Alter::table("auth_totp")
                .add_column(schema::timestamp_with_time_zone_null("locked_until")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("auth_totp").drop_column("locked_until"));
        plan.alter_table(Alter::table("auth_totp").drop_column("failed_attempts"));
    }
}
