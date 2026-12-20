//! Lần xin link yêu cầu: `resolved_at` ghi lúc job đã tra địa chỉ, khớp chủ thể hay không. Dòng không khớp không còn bị
//! xoá ngay mà ở lại tới hạn (như dòng khớp), để module gửi thư gửi thư "không có hồ sơ" — hai trường hợp như nhau ở mọi
//! dấu vết. Bảng không vào bản xuất dữ liệu khách. Dòng có sẵn: dòng đã gắn chủ thể là đã tra (`resolved_at` =
//! `created_at`); dòng chưa gắn là chưa tra (job còn chạy sẽ tra).
//!
//! Chạy trên cả SQLite và Postgres.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0017_request_link_resolved"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("privacy_request_link")
                .add_column(schema::timestamp_with_time_zone_null("resolved_at")),
        );
        plan.sql(
            "UPDATE privacy_request_link SET resolved_at = created_at WHERE subject_id IS NOT NULL",
        );
    }

    fn down(&self, plan: &mut Plan) {
        // Dòng đã tra mà không khớp chỉ có từ bản này: bỏ, như bản trước xoá ngay.
        plan.sql(
            "DELETE FROM privacy_request_link WHERE resolved_at IS NOT NULL AND subject_id IS NULL",
        );
        plan.alter_table(Alter::table("privacy_request_link").drop_column("resolved_at"));
    }
}
