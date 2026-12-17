//! Địa chỉ nhận tin về kết quả yêu cầu của người không có tài khoản hay của cha mẹ / người giám hộ gửi thay: giữ
//! trên dòng yêu cầu đến khi yêu cầu đóng quá hạn giữ (`requests::CONTACT_KEEP_HOURS`), rồi xoá. Dòng có sẵn: chưa có.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0016_request_contact"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("privacy_request")
                .add_column(schema::string_len_null("contact_email", 254)),
        );
        plan.alter_table(
            Alter::table("privacy_request")
                .add_column(schema::string_len_null("contact_locale", 8)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("privacy_request").drop_column("contact_locale"));
        plan.alter_table(Alter::table("privacy_request").drop_column("contact_email"));
    }
}
