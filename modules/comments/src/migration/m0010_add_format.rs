//! Cột `format` của bình luận: `text` (chữ thường) hay `markdown` (Markdown giới hạn).
//! Dòng có sẵn nhận `text`, nên hiển thị như trước.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0010_add_format"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("comments_comments")
                .add_column(schema::string_len("format", 16).default("text")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("comments_comments").drop_column("format"));
    }
}
