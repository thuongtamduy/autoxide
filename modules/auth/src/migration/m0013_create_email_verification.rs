//! Bảng `auth_email_verification`: token xác minh email đã gửi qua mail.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{ForeignKey, ForeignKeyAction, Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0013_create_email_verification"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("auth_email_verification")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("user_id"))
                // Địa chỉ cần xác minh: email hiện tại, hoặc email mới khi đổi email.
                .column(schema::string_len("email", 254))
                // SHA-256 của token gửi trong mail. Không lưu token gốc.
                .column(schema::string_len("token_hash", 64))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .column(schema::timestamp_with_time_zone_null("used_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .foreign_key(
                    ForeignKey::new("auth_email_verification_user_fk")
                        .from("auth_email_verification", ["user_id"])
                        .to("auth_user", ["id"])
                        .on_delete(ForeignKeyAction::Cascade),
                ),
        );
        plan.create_index(
            Index::unique("auth_email_verification_hash_unique")
                .on("auth_email_verification", ["token_hash"]),
        );
        plan.create_index(
            Index::new("auth_email_verification_user_idx")
                .on("auth_email_verification", ["user_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("auth_email_verification");
    }
}
