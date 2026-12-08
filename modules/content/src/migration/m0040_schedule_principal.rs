//! Bản chụp quyền của người đặt lịch đăng (JSON của `PrincipalSnapshot`): lịch chạy bằng quyền lúc chạy của họ giới
//! hạn bởi bản chụp — rào nút, rào bản ghi của API key đã dùng áp lại, key bị thu hồi thì lịch không chạy. Dòng cũ để
//! `NULL`: lịch không chạy (`content.schedule_blocked`), như yêu cầu dịch không có bản chụp.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

const TABLE: &str = "content_schedules";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0040_schedule_principal"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(TABLE).add_column(schema::text_null("principal")));
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(TABLE).drop_column("principal"));
    }
}
