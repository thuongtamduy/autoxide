//! Bảng `auth_password_reset`: token đặt lại mật khẩu đã gửi qua mail.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{ForeignKey, ForeignKeyAction, Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0011_create_password_reset"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("auth_password_reset")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("user_id"))
                // SHA-256 của token gửi trong mail. Không lưu token gốc.
                .column(schema::string_len("token_hash", 64))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .column(schema::timestamp_with_time_zone_null("used_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .foreign_key(
                    ForeignKey::new("auth_password_reset_user_fk")
                        .from("auth_password_reset", ["user_id"])
                        .to("auth_user", ["id"])
                        .on_delete(ForeignKeyAction::Cascade),
                ),
        );
        plan.create_index(
            Index::unique("auth_password_reset_hash_unique")
                .on("auth_password_reset", ["token_hash"]),
        );
        plan.create_index(
            Index::new("auth_password_reset_user_idx").on("auth_password_reset", ["user_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("auth_password_reset");
    }
}
