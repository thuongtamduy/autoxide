//! Tài khoản người mua chỉ có số điện thoại (bước 47): `email` vẫn NOT NULL,
//! tài khoản không có email giữ `''`. Unique email thành index một phần (`WHERE email <> ''`) để nhiều
//! tài khoản không email cùng tồn tại; thêm `phone_key` (HMAC của số theo khách, `SecretKey::phone_key`)
//! unique theo (khách, realm) — NULL không đụng nhau trên cả SQLite và Postgres.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Index, Plan};

pub(crate) struct Migration;

const EMAIL_UNIQUE: &str = "auth_user_email_unique";
const PHONE_UNIQUE: &str = "auth_user_phone_unique";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0043_phone_accounts"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("auth_user").add_column(schema::string_len_null("phone_key", 64)),
        );
        plan.drop_index(EMAIL_UNIQUE, "auth_user");
        plan.create_index(
            Index::unique(EMAIL_UNIQUE)
                .on("auth_user", ["tenant_id", "realm", "email"])
                .filter(r#""email" <> ''"#),
        );
        plan.create_index(
            Index::unique(PHONE_UNIQUE).on("auth_user", ["tenant_id", "realm", "phone_key"]),
        );
    }

    // Lùi lại khi đã có hai tài khoản không email cùng khách và realm thì vấp unique: xoá trước.
    fn down(&self, plan: &mut Plan) {
        plan.drop_index(PHONE_UNIQUE, "auth_user");
        plan.drop_index(EMAIL_UNIQUE, "auth_user");
        plan.create_index(
            Index::unique(EMAIL_UNIQUE).on("auth_user", ["tenant_id", "realm", "email"]),
        );
        plan.alter_table(Alter::table("auth_user").drop_column("phone_key"));
    }
}
