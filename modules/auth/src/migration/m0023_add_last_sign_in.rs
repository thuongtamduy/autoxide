//! Cột `last_sign_in_at` của `auth_user`: lúc người dùng mở phiên gần nhất (đề bài giao diện B1). Tài khoản có sẵn để `NULL` (chưa biết) tới lần đăng nhập sau.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0023_add_last_sign_in"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("auth_user")
                .add_column(schema::timestamp_with_time_zone_null("last_sign_in_at")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("auth_user").drop_column("last_sign_in_at"));
    }
}
