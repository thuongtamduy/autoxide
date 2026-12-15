//! Yêu cầu của chủ thể không có tài khoản, và yêu cầu do cha mẹ / người giám hộ gửi thay trẻ em (Luật 91/2025/QH15
//! Điều 24 khoản 2: người đại diện theo pháp luật thay mặt thực hiện quyền): ai gửi thay (quan hệ, tên). Dòng có sẵn:
//! chính chủ thể gửi.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0008_request_guardian"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("privacy_request")
                .add_column(schema::string_len_null("guardian_relation", 20)),
        );
        plan.alter_table(
            Alter::table("privacy_request")
                .add_column(schema::string_len_null("guardian_name", 200)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("privacy_request").drop_column("guardian_name"));
        plan.alter_table(Alter::table("privacy_request").drop_column("guardian_relation"));
    }
}
