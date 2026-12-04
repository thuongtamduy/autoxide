//! Thông tin để người dùng nhận ra từng phiên đăng nhập của mình: thiết bị
//! (`user_agent`) và lúc phiên bắt đầu (`session_started_at`). Mỗi refresh token mới của
//! một họ chép lại hai giá trị này từ token trước.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0015_add_session_details"
    }

    fn up(&self, plan: &mut Plan) {
        // Mỗi lệnh `ALTER TABLE` một cột: SQLite không nhận nhiều thay đổi trong một lệnh.
        // Cột cho phép NULL: phiên có sẵn không biết thiết bị, lúc bắt đầu lấy theo token.
        plan.alter_table(
            Alter::table("auth_refresh_token")
                .add_column(schema::string_len_null("user_agent", 255)),
        );
        plan.alter_table(
            Alter::table("auth_refresh_token")
                .add_column(schema::timestamp_with_time_zone_null("session_started_at")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        for column in ["session_started_at", "user_agent"] {
            plan.alter_table(Alter::table("auth_refresh_token").drop_column(column));
        }
    }
}
