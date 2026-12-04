//! Bảng `auth_mfa_challenge`: lượt đăng nhập đã qua mật khẩu, đang chờ lớp thứ hai.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{ForeignKey, ForeignKeyAction, Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0008_create_mfa_challenge"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("auth_mfa_challenge")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("user_id"))
                // SHA-256 của `mfa_token` trả cho client. Không lưu token gốc.
                .column(schema::string_len("token_hash", 64))
                .column(schema::integer("attempts"))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .foreign_key(
                    ForeignKey::new("auth_mfa_challenge_user_fk")
                        .from("auth_mfa_challenge", ["user_id"])
                        .to("auth_user", ["id"])
                        .on_delete(ForeignKeyAction::Cascade),
                ),
        );
        plan.create_index(
            Index::unique("auth_mfa_challenge_hash_unique")
                .on("auth_mfa_challenge", ["token_hash"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("auth_mfa_challenge");
    }
}
