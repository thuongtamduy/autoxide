//! Đổi token cho agent (RFC 8693, bước 71 G4): grant con sinh từ access token của một
//! grant đã duyệt — hẹp quyền hơn, sống ngắn, thu hồi theo grant cha. `parent_grant_id` NULL: grant do người duyệt.
//! `actor_name`: tên agent nhận token con (chưa tin, chỉ để hiển thị và ghi nhật ký).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Index, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0050_oauth_exchange"
    }

    fn up(&self, plan: &mut Plan) {
        // SQLite chỉ thêm được một cột mỗi lệnh `ALTER TABLE`.
        plan.alter_table(
            Alter::table("auth_oauth_grants").add_column(schema::uuid_null("parent_grant_id")),
        );
        plan.alter_table(
            Alter::table("auth_oauth_grants")
                .add_column(schema::string_len_null("actor_name", 100)),
        );
        // Thu hồi dây chuyền và đếm grant con còn sống của một grant cha.
        plan.create_index(
            Index::new("auth_oauth_grants_parent_idx")
                .on("auth_oauth_grants", ["tenant_id", "parent_grant_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("auth_oauth_grants_parent_idx", "auth_oauth_grants");
        plan.alter_table(Alter::table("auth_oauth_grants").drop_column("actor_name"));
        plan.alter_table(Alter::table("auth_oauth_grants").drop_column("parent_grant_id"));
    }
}
