//! Cột `actor_kind` (`system` / `user` / `public`): ai gây ra thay đổi, kể cả người lạ chưa đăng
//! nhập. Dòng cũ để trống: hiểu theo `actor_user_id`.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0002_add_actor_kind"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("audit_entry").add_column(schema::string_len_null("actor_kind", 16)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("audit_entry").drop_column("actor_kind"));
    }
}
