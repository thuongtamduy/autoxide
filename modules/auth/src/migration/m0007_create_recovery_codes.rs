//! Bảng `auth_recovery_code`: mã khôi phục dùng một lần khi mất thiết bị TOTP.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{ForeignKey, ForeignKeyAction, Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0007_create_recovery_codes"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("auth_recovery_code")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("user_id"))
                // SHA-256 của mã đã chuẩn hoá. Không lưu mã gốc.
                .column(schema::string_len("code_hash", 64))
                .column(schema::timestamp_with_time_zone_null("used_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .foreign_key(
                    ForeignKey::new("auth_recovery_code_user_fk")
                        .from("auth_recovery_code", ["user_id"])
                        .to("auth_user", ["id"])
                        .on_delete(ForeignKeyAction::Cascade),
                ),
        );
        plan.create_index(
            Index::new("auth_recovery_code_user_idx")
                .on("auth_recovery_code", ["user_id", "code_hash"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("auth_recovery_code");
    }
}
