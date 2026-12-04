//! Xác nhận lại cho việc nhạy cảm (bước 54 P5): mỗi dòng refresh token giữ lần đăng nhập hay xác
//! nhận lại gần nhất của phiên, để access token cấp lại khi refresh vẫn mang đúng `auth_time`.
//! Phiên có từ trước: NULL — đọc là lúc phiên bắt đầu.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0042_session_authenticated_at"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("auth_refresh_token")
                .add_column(schema::timestamp_with_time_zone_null("authenticated_at")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("auth_refresh_token").drop_column("authenticated_at"));
    }
}
