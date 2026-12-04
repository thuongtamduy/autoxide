//! Cột `secret` của `auth_totp` thành `text` (bước 33 B12): secret đã mã hoá (`sealed:v1:…`) dài
//! hơn 64 ký tự. SQLite không giới hạn độ dài `varchar` nên không phải làm gì; Postgres đổi kiểu
//! cột (`ALTER TABLE … ALTER COLUMN … TYPE`), giữ dữ liệu.

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0027_widen_totp_secret"
    }

    fn up(&self, plan: &mut Plan) {
        if plan.backend() != DatabaseBackend::Postgres {
            return;
        }
        plan.alter_table(Alter::table("auth_totp").modify_column(schema::text("secret")));
    }

    fn down(&self, plan: &mut Plan) {
        if plan.backend() != DatabaseBackend::Postgres {
            return;
        }
        // Chỉ chạy được khi secret đã về chữ thường (upgrade `u0001` đã `down`).
        plan.alter_table(Alter::table("auth_totp").modify_column(schema::string_len("secret", 64)));
    }
}
