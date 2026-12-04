//! Người cấu hình nhà cung cấp OIDC: người tạo hay sửa gần nhất.
//! Tự liên kết tài khoản theo email chỉ khi người này có mọi permission của tài khoản đó. Dòng có
//! từ trước: NULL — chỉ tự liên kết tài khoản không có permission nào cho tới khi được lưu lại.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0046_oidc_configured_by"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("auth_oidc_provider").add_column(schema::uuid_null("configured_by")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("auth_oidc_provider").drop_column("configured_by"));
    }
}
