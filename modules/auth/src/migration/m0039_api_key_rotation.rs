//! Xoay vòng API key (bước 54 P4): key mới ghi key nó thay (`rotated_from`), để audit và giao diện
//! nối được chuỗi key của một máy.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0039_api_key_rotation"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("auth_api_key").add_column(schema::uuid_null("rotated_from")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("auth_api_key").drop_column("rotated_from"));
    }
}
