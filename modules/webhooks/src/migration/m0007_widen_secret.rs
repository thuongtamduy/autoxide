//! Cột `secret` của `webhooks_endpoint` thành `text` (bước 33 B7): giá trị đã mã hoá
//! (`sealed:v1:…`) dài hơn 100 ký tự. SQLite không giới hạn độ dài `varchar` nên không phải làm
//! gì; Postgres đổi kiểu cột (`ALTER TABLE … ALTER COLUMN … TYPE`), giữ dữ liệu.

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::migration::{Alter, Plan, schema};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0007_widen_secret"
    }

    fn up(&self, plan: &mut Plan) {
        if plan.backend() != DatabaseBackend::Postgres {
            return;
        }
        plan.alter_table(Alter::table("webhooks_endpoint").modify_column(schema::text("secret")));
    }

    fn down(&self, plan: &mut Plan) {
        if plan.backend() != DatabaseBackend::Postgres {
            return;
        }
        // Chỉ chạy được khi secret đã về chữ thường (upgrade `u0001` đã `down`).
        plan.alter_table(
            Alter::table("webhooks_endpoint").modify_column(schema::string_len("secret", 100)),
        );
    }
}
