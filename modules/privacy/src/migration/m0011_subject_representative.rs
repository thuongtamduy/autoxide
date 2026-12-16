//! Người thành niên có người đại diện theo pháp luật (Luật 91/2025/QH15 Điều 24 khoản 2, 3; Bộ luật Dân sự 2015 Điều
//! 22–24, 136: mất / hạn chế năng lực hành vi dân sự, khó khăn trong nhận thức, làm chủ hành vi): căn cứ nhân sự ghi
//! (vd. số quyết định của Toà án). Có căn cứ thì đồng ý / yêu cầu như với trẻ em dưới tuổi tự đồng ý. Dòng có sẵn: không.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0011_subject_representative"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("privacy_subject")
                .add_column(schema::string_len_null("representative_basis", 500)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("privacy_subject").drop_column("representative_basis"));
    }
}
