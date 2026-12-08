//! Bản chụp quyền của người yêu cầu dịch (JSON của `PrincipalSnapshot`), như lượt trang AI và bộ nháp chiến dịch: job
//! dịch chạy bằng quyền hiện tại của họ giới hạn bởi bản chụp (rào nút, rào bản ghi của key không mất khi job chạy).
//! Dòng cũ để `NULL`: job coi như không còn ai đứng sau yêu cầu (`content.ai_requester_gone`).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

const TABLE: &str = "content_translation_requests";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0039_translation_principal"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(TABLE).add_column(schema::text_null("principal")));
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(TABLE).drop_column("principal"));
    }
}
