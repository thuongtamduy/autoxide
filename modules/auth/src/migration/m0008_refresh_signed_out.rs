//! `signed_out` on `auth_refresh_token`: the session was ended by signing out with its own refresh token.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

// Token đã thu hồi mà còn bị gửi tới là dấu hiệu token bị đánh cắp — trừ khi phiên bị kết thúc bởi chính người giữ
// token (đăng xuất bằng token đó: tab cũ làm mới sau khi đăng xuất). Cột này phân biệt hai trường hợp; dòng cũ là
// `false` (cảnh báo nhiều hơn chứ không bỏ sót).
impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0008_refresh_signed_out"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("auth_refresh_token")
                .add_column(schema::boolean("signed_out").default(false)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("auth_refresh_token").drop_column("signed_out"));
    }
}
