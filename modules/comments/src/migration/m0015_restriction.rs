//! Cột `restricted_status` của bình luận (bước 37): bình luận bị ẩn tạm vì vụ việc của
//! `compliance` (báo vi phạm…) giữ trạng thái trước khi ẩn để hiện lại đúng như cũ. `NULL`: không ẩn.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0015_restriction"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("comments_comments")
                .add_column(schema::string_len_null("restricted_status", 16)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("comments_comments").drop_column("restricted_status"));
    }
}
