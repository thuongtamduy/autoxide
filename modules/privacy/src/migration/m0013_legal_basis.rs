//! Căn cứ xử lý của mục đích (đồng ý, hay một trường hợp không cần đồng ý — Luật 91/2025/QH15 Điều 19 khoản 1), ghi
//! theo phiên bản thông báo kèm chi tiết; căn cứ từ chối của yêu cầu bị từ chối (Điều 10 khoản 1, Điều 14 khoản 2).
//! Mục đích và thông báo đã có trước đó đều dựa trên đồng ý (`consent`).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0013_legal_basis"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("privacy_purpose")
                .add_column(schema::string_len("legal_basis", 50).default("consent")),
        );
        plan.alter_table(
            Alter::table("privacy_notice")
                .add_column(schema::string_len("legal_basis", 50).default("consent")),
        );
        plan.alter_table(
            Alter::table("privacy_notice").add_column(schema::text_null("basis_detail")),
        );
        plan.alter_table(
            Alter::table("privacy_request")
                .add_column(schema::string_len_null("refusal_basis", 50)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("privacy_request").drop_column("refusal_basis"));
        plan.alter_table(Alter::table("privacy_notice").drop_column("basis_detail"));
        plan.alter_table(Alter::table("privacy_notice").drop_column("legal_basis"));
        plan.alter_table(Alter::table("privacy_purpose").drop_column("legal_basis"));
    }
}
