//! `auth_identity.by_owner`: whether the account owner made the link in their own session, or it was made for them (by
//! matching email, or together with the account).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0016_identity_by_owner"
    }

    // Liên kết có từ trước: không cột nào cho biết ai đã tạo nó, nên coi như tự gộp (`false`) — đường chặt. Tài khoản không
    // có quyền nào, người dùng cuối và tài khoản trong quyền của người bảo lãnh nơi phát vẫn đăng nhập như cũ; người khác
    // đăng nhập cách thường một lần rồi liên kết lại.
    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("auth_identity").add_column(schema::boolean("by_owner").default(false)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("auth_identity").drop_column("by_owner"));
    }
}
