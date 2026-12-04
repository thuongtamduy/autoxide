//! Cột `auth_user.email_verified_at`: lúc chủ tài khoản xác nhận email là của mình.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0012_add_email_verified"
    }

    fn up(&self, plan: &mut Plan) {
        // Cột cho phép NULL: SQLite và Postgres đều thêm được bằng `ALTER TABLE … ADD`.
        // Tài khoản có sẵn coi như chưa xác minh.
        plan.alter_table(
            Alter::table("auth_user")
                .add_column(schema::timestamp_with_time_zone_null("email_verified_at")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("auth_user").drop_column("email_verified_at"));
    }
}
