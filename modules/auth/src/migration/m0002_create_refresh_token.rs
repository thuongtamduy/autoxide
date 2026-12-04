//! Bảng `auth_refresh_token`: refresh token đã cấp, để xoay vòng và phát hiện dùng lại.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{ForeignKey, ForeignKeyAction, Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0002_create_refresh_token"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("auth_refresh_token")
                .column(schema::pk_uuid("id"))
                // Mọi token sinh ra từ cùng một lần đăng nhập chung một `family_id`:
                // phát hiện dùng lại thì thu hồi cả họ.
                .column(schema::uuid("family_id"))
                .column(schema::uuid("user_id"))
                // SHA-256 của token (base64url, 43 ký tự). Không lưu token gốc.
                .column(schema::string_len("token_hash", 64))
                .column(schema::timestamp_with_time_zone("expires_at"))
                // Đã đổi lấy token mới lúc nào; dùng lại token đã đổi là dấu hiệu bị lộ.
                .column(schema::timestamp_with_time_zone_null("used_at"))
                .column(schema::timestamp_with_time_zone_null("revoked_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                // Cùng module nên được có foreign key (luật chỉ cấm xuyên module).
                .foreign_key(
                    ForeignKey::new("auth_refresh_token_user_fk")
                        .from("auth_refresh_token", ["user_id"])
                        .to("auth_user", ["id"])
                        .on_delete(ForeignKeyAction::Cascade),
                ),
        );
        plan.create_index(
            Index::unique("auth_refresh_token_hash_unique")
                .on("auth_refresh_token", ["token_hash"]),
        );
        plan.create_index(
            Index::new("auth_refresh_token_family_idx").on("auth_refresh_token", ["family_id"]),
        );
        plan.create_index(
            Index::new("auth_refresh_token_user_idx").on("auth_refresh_token", ["user_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("auth_refresh_token");
    }
}
