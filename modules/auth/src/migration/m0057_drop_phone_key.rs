//! Gỡ đăng nhập bằng số điện thoại: bỏ index unique `(tenant_id, realm, phone_key)` và cột
//! `phone_key` mà `m0043_phone_accounts` thêm. Index một phần của email (`WHERE email <> ''`) giữ
//! nguyên: tài khoản không email tạo trước đó vẫn còn trong bảng.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Index, Plan};

pub(crate) struct Migration;

const PHONE_UNIQUE: &str = "auth_user_phone_unique";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0057_drop_phone_key"
    }

    // Bỏ index trước rồi mới bỏ cột: SQLite không bỏ được cột còn nằm trong index.
    fn up(&self, plan: &mut Plan) {
        plan.drop_index(PHONE_UNIQUE, "auth_user");
        // migration-safety: tính năng đăng nhập bằng số đã gỡ, không bản nào còn đọc / ghi cột này.
        plan.alter_table(Alter::table("auth_user").drop_column("phone_key"));
    }

    // Lùi lại: cột trở về rỗng (giá trị cũ đã mất cùng cột).
    fn down(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("auth_user").add_column(schema::string_len_null("phone_key", 64)),
        );
        plan.create_index(
            Index::unique(PHONE_UNIQUE).on("auth_user", ["tenant_id", "realm", "phone_key"]),
        );
    }
}
