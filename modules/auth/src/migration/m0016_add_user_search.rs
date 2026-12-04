//! Cột `auth_user.search_text`: email và tên viết thường, để tìm người dùng.
//!
//! Viết thường trong Rust (Unicode đầy đủ, vd `Đạt` → `đạt`) rồi mới lưu: hàm `LOWER`
//! của SQLite chỉ đổi chữ ASCII, của Postgres đổi mọi chữ — tìm bằng `LOWER` trong SQL
//! sẽ cho hai kết quả khác nhau trên hai database.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

use super::m0017_fold_user_search::Rewrite;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0016_add_user_search"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("auth_user").add_column(schema::string("search_text").default("")),
        );
        // Điền cho tài khoản có sẵn, từng dòng (bảng người dùng không lớn tới mức cần
        // làm theo lô).
        plan.data(Rewrite(search_text));
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("auth_user").drop_column("search_text"));
    }
}

/// Chép lại cách tính ở `user::service::search_text` lúc viết migration này: migration
/// đã commit không được đổi theo code về sau.
pub(super) fn search_text(email: &str, name: &str) -> String {
    format!("{email} {name}").to_lowercase()
}
