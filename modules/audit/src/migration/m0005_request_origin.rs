//! Nguồn request của dòng audit (`request_id`, `client_ip`, `client_port`, `origin_mac`): nhật ký hệ thống phải có IP và
//! cổng nguồn của lần đăng nhập / đăng xuất (NĐ 333/2026/NĐ-CP Điều 16 khoản 6 điểm b). Index `(tenant_id, request_id,
//! id)` cho bộ lọc `request_id` (nối dòng audit với nhật ký request). Dòng cũ để trống: không có nguồn.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0005_request_origin"
    }

    // Mỗi cột một câu `ALTER`: SQLite chỉ nhận một thay đổi mỗi câu.
    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("audit_entry").add_column(schema::string_len_null("request_id", 64)),
        );
        plan.alter_table(
            Alter::table("audit_entry").add_column(schema::string_len_null("client_ip", 45)),
        );
        plan.alter_table(
            Alter::table("audit_entry").add_column(schema::integer_null("client_port")),
        );
        plan.alter_table(
            Alter::table("audit_entry").add_column(schema::string_len_null("origin_mac", 64)),
        );
        plan.create_index(
            Index::new("audit_entry_request_idx")
                .on("audit_entry", ["tenant_id", "request_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("audit_entry_request_idx", "audit_entry");
        plan.alter_table(Alter::table("audit_entry").drop_column("origin_mac"));
        plan.alter_table(Alter::table("audit_entry").drop_column("client_port"));
        plan.alter_table(Alter::table("audit_entry").drop_column("client_ip"));
        plan.alter_table(Alter::table("audit_entry").drop_column("request_id"));
    }
}
