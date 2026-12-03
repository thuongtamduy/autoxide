//! Cột `decorative` của `media_item`: ảnh chỉ để trang trí — `alt` để trống có chủ ý, khác "chưa
//! có alt" (đề bài giao diện B5). Tệp có sẵn: `false`.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0010_add_decorative"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("media_item").add_column(schema::boolean("decorative").default(false)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("media_item").drop_column("decorative"));
    }
}
