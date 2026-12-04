//! Bảng `auth_login_throttle`: đếm lần đăng nhập sai theo email, để khoá tạm việc
//! đoán mật khẩu.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0004_create_login_throttle"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("auth_login_throttle")
                .column(schema::pk_uuid("id"))
                // SHA-256 của email đã chuẩn hoá: email lạ (gõ sai, kẻ dò) không bị
                // lưu lại nguyên văn.
                .column(schema::string_len("account_key", 64))
                .column(schema::integer("failures"))
                .column(schema::timestamp_with_time_zone("window_started_at"))
                .column(schema::timestamp_with_time_zone_null("locked_until")),
        );
        plan.create_index(
            Index::unique("auth_login_throttle_key_unique")
                .on("auth_login_throttle", ["account_key"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("auth_login_throttle");
    }
}
