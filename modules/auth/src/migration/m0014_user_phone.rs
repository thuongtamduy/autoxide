//! `auth_user_phone`: the phone number an account owner proved is theirs (a one-time code sent by SMS), and the
//! number waiting for that proof. One row per account; deleting the account deletes it.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0014_user_phone"
    }

    // Một dòng cho mỗi tài khoản (khoá chính `user_id`); xoá tài khoản thì dòng đi theo (khoá ngoại trong cùng module).
    // Mã một lần chỉ lưu bản băm HMAC (`code_hash`), không bao giờ mã thô. Mọi lần đọc theo `user_id`: không cần index
    // thêm.
    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("auth_user_phone")
                .column(schema::uuid("tenant_id"))
                .column(schema::pk_uuid("user_id"))
                .column(schema::text_null("number"))
                .column(schema::timestamp_with_time_zone_null("verified_at"))
                .column(schema::text_null("pending_number"))
                .column(schema::text_null("code_hash"))
                .column(schema::timestamp_with_time_zone_null("code_expires_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .foreign_key(
                    ForeignKey::new("auth_user_phone_user_fk")
                        .from("auth_user_phone", ["user_id"])
                        .to("auth_user", ["id"])
                        .on_delete(ForeignKeyAction::Cascade),
                ),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("auth_user_phone");
    }
}
