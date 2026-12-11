//! Đồng ý theo phiên bản thông báo: thông báo đổi nội dung trọng yếu thì đồng ý cho bản cũ thôi tính.
//!
//! - `privacy_purpose.consent_from_version`: phiên bản thông báo thấp nhất mà một lần đồng ý còn tính. Dòng cũ lấy 1:
//!   mọi đồng ý đã ghi vẫn tính như trước migration.
//! - `privacy_notice.reconsent`: phiên bản này đòi xin lại đồng ý (đặt `consent_from_version` bằng nó). Dòng cũ lấy
//!   `false`, khớp với cột trên.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0002_notice_reconsent"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("privacy_purpose")
                .add_column(schema::integer("consent_from_version").default(1)),
        );
        plan.alter_table(
            Alter::table("privacy_notice").add_column(schema::boolean("reconsent").default(false)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("privacy_notice").drop_column("reconsent"));
        plan.alter_table(Alter::table("privacy_purpose").drop_column("consent_from_version"));
    }
}
