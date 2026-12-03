//! Cột `ai_reviewed_by` của `content_schedules`: người (đăng nhập, không phải API key) xác nhận
//! đã duyệt nội dung do AI tạo lúc đặt lịch đăng (đề bài giao diện B4). Lịch có sẵn để
//! `NULL` (không xác nhận) — như đăng mà không gửi `ai_reviewed`.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0009_schedule_ai_review"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("content_schedules").add_column(schema::uuid_null("ai_reviewed_by")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("content_schedules").drop_column("ai_reviewed_by"));
    }
}
