//! Bảng `auth_totp`: secret TOTP của người dùng đã bật (hoặc đang bật) MFA.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{ForeignKey, ForeignKeyAction, Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0006_create_totp"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("auth_totp")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("user_id"))
                // Secret dạng base32 (RFC 4648), như ứng dụng authenticator nhận.
                .column(schema::string_len("secret", 64))
                // `NULL`: đang bật dở, chưa nhập mã xác nhận — chưa có hiệu lực.
                .column(schema::timestamp_with_time_zone_null("confirmed_at"))
                // Bước thời gian (30 giây) của mã dùng gần nhất: mã của bước này
                // hay bước trước đó không được nhận lại (RFC 6238 mục 5.2).
                .column(schema::big_integer_null("last_used_step"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .foreign_key(
                    ForeignKey::new("auth_totp_user_fk")
                        .from("auth_totp", ["user_id"])
                        .to("auth_user", ["id"])
                        .on_delete(ForeignKeyAction::Cascade),
                ),
        );
        plan.create_index(Index::unique("auth_totp_user_unique").on("auth_totp", ["user_id"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("auth_totp");
    }
}
