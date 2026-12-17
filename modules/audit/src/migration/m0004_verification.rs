//! Bảng `audit_verification`: kết quả lần kiểm chuỗi gần nhất của mỗi khách. Kiểm cả chuỗi đọc mọi dòng của khách,
//! quá lâu cho một request trên khách lớn: chạy thành job `audit.verify_chain`, API đọc kết quả lưu ở đây.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0004_verification"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("audit_verification")
                .column(schema::uuid("tenant_id"))
                .column(schema::timestamp_with_time_zone_null("requested_at"))
                .column(schema::uuid_null("requested_by"))
                .column(schema::timestamp_with_time_zone_null("checked_at"))
                .column(schema::string_len_null("status", 16))
                .column(schema::big_integer("entries"))
                .column(schema::big_integer_null("removed_before"))
                .column(schema::big_integer_null("broken_sequence"))
                .column(schema::uuid_null("broken_entry_id"))
                .column(schema::string_len_null("reason", 200))
                .column(schema::big_integer_null("checkpoint_sequence"))
                .column(schema::uuid_null("key_id"))
                .column(schema::string_len_null("mac", 64))
                .primary_key(["tenant_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("audit_verification");
    }
}
