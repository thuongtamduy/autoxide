//! Deny thắng allow trên role (bước 54): mỗi dòng `auth_role_permission` có `effect` —
//! `allow` (cấp, như mọi dòng có từ trước) hay `deny` (cấm: không role nào khác của người dùng, kể
//! cả role toàn quyền, cấp lại được). Một cột thay vì bảng riêng để quyền của người gọi vẫn nạp
//! bằng một câu.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0037_role_denies"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("auth_role_permission")
                .add_column(schema::string_len("effect", 8).default("allow")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("auth_role_permission").drop_column("effect"));
    }
}
