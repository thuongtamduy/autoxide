//! Bảng `auth_user`: tài khoản người dùng.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_user"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("auth_user")
                .column(schema::pk_uuid("id"))
                // 254: độ dài tối đa của một địa chỉ email (RFC 5321).
                .column(schema::string_len("email", 254))
                .column(schema::string_len("name", 200))
                // Chuỗi PHC của Argon2id (`$argon2id$v=19$m=…`). `NULL`: tài khoản
                // chưa đặt mật khẩu, không đăng nhập bằng mật khẩu được.
                .column(schema::text_null("password_hash"))
                .column(schema::timestamp_with_time_zone_null("disabled_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Email đã chuẩn hoá về chữ thường trước khi lưu, nên index thường đủ để
        // chặn trùng không phân biệt hoa thường — trên cả hai database.
        plan.create_index(Index::unique("auth_user_email_unique").on("auth_user", ["email"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("auth_user");
    }
}
