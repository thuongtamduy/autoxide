//! `auth_identity_verification`: that the identity of an account was verified with an identity provider, and how; never
//! who the person is. One row per account and method; deleting the account deletes it.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0015_identity_verification"
    }

    // Một dòng cho mỗi phương thức của tài khoản. Khoá chính ghép, không có `id` riêng: gộp khách mà tài khoản có ở cả hai
    // bên thì dòng trùng khoá chính được bỏ qua, còn trùng một unique khác thì chặn cả lượt gộp. Xoá tài khoản thì dòng đi
    // theo (khoá ngoại trong cùng module). Không có cột nào cho số định danh, họ tên, ngày sinh. Mọi lần đọc theo khách
    // và `user_id`, đúng đầu khoá chính: không cần index khác.
    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("auth_identity_verification")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("user_id"))
                .column(schema::text("method"))
                .column(schema::boolean("by_owner"))
                .column(schema::text("provider"))
                .column(schema::timestamp_with_time_zone("verified_at"))
                .column(schema::text_null("reference_hash"))
                .primary_key(["tenant_id", "user_id", "method"])
                .foreign_key(
                    ForeignKey::new("auth_identity_verification_user_fk")
                        .from("auth_identity_verification", ["user_id"])
                        .to("auth_user", ["id"])
                        .on_delete(ForeignKeyAction::Cascade),
                ),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("auth_identity_verification");
    }
}
