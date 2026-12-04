//! Bảng passkey:
//!
//! - `auth_passkey`: mỗi dòng một passkey đã đăng ký. Lưu khoá CÔNG KHAI và trạng thái do
//!   thư viện WebAuthn mã hoá thành byte; không có secret nào.
//! - `auth_passkey_ceremony`: nghi thức đăng ký / đăng nhập đang dở (challenge đã gửi
//!   cho trình duyệt). Lưu trong database để máy chủ khác hoàn tất được; dùng một lần,
//!   hết hạn sau vài phút, job dọn dẹp xoá dòng cũ.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{ForeignKey, ForeignKeyAction, Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0014_create_passkeys"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("auth_passkey")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("user_id"))
                // Credential ID do authenticator đặt (tối đa 1023 byte), duy nhất.
                .column(schema::blob("credential_id"))
                // User handle WebAuthn của người dùng: giống nhau cho mọi passkey của
                // cùng một người.
                .column(schema::blob("user_handle"))
                .column(schema::blob("static_state"))
                .column(schema::blob("dynamic_state"))
                .column(schema::string_len("name", 100))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone_null("last_used_at"))
                .foreign_key(
                    ForeignKey::new("auth_passkey_user_fk")
                        .from("auth_passkey", ["user_id"])
                        .to("auth_user", ["id"])
                        .on_delete(ForeignKeyAction::Cascade),
                ),
        );
        plan.create_index(
            Index::unique("auth_passkey_credential_unique").on("auth_passkey", ["credential_id"]),
        );
        plan.create_index(
            Index::new("auth_passkey_user_idx").on("auth_passkey", ["user_id", "id"]),
        );
        plan.create_table(
            Table::new("auth_passkey_ceremony")
                .column(schema::pk_uuid("id"))
                // Người đăng ký passkey; NULL khi là nghi thức đăng nhập.
                .column(schema::uuid_null("user_id"))
                .column(schema::blob("state"))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .foreign_key(
                    ForeignKey::new("auth_passkey_ceremony_user_fk")
                        .from("auth_passkey_ceremony", ["user_id"])
                        .to("auth_user", ["id"])
                        .on_delete(ForeignKeyAction::Cascade),
                ),
        );
        plan.create_index(
            Index::new("auth_passkey_ceremony_expires_idx")
                .on("auth_passkey_ceremony", ["expires_at"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("auth_passkey_ceremony");
        plan.drop_table("auth_passkey");
    }
}
