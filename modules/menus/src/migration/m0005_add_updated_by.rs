//! Cột `updated_by` của `menus_menus`: người tạo hay thay cây mục gần nhất (đề bài giao diện A6). Menu có sẵn để `NULL` (không biết ai sửa).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0005_add_updated_by"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("menus_menus").add_column(schema::uuid_null("updated_by")));
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("menus_menus").drop_column("updated_by"));
    }
}
