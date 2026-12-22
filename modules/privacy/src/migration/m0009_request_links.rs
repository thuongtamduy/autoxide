//! Chủ thể không có tài khoản tự xin lại link yêu cầu bằng email: `privacy_request_link` giữ địa chỉ email thô của
//! người vừa xin đủ lâu để tra và gửi thư (không khớp chủ thể thì xoá ngay), tối đa một ngày; `privacy_throttle` đếm số lần xin theo
//! địa chỉ mạng và theo email (khoá đếm lưu dạng HMAC, kernel tự dọn).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};

const MODULE: &str = "privacy";

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0009_request_links"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("privacy_request_link")
                .column(schema::uuid("tenant_id"))
                .column(schema::pk_uuid("id"))
                .column(schema::uuid_null("subject_id"))
                .column(schema::string_len("email", 254))
                .column(schema::string_len("locale", 10))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        // Job dọn quét mọi khách theo tuổi dòng.
        plan.create_index(
            Index::new("privacy_request_link_created_sweep_idx")
                .on("privacy_request_link", ["created_at"]),
        );
        helper_tables(plan, MODULE, &[HelperTable::Throttle]);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, MODULE, &[HelperTable::Throttle]);
        plan.drop_table("privacy_request_link");
    }
}
