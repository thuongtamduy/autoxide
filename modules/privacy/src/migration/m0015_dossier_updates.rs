//! Hạn cập nhật hồ sơ đánh giá tác động đã nộp (Nghị định 356/2025/NĐ-CP Điều 20: 06 tháng kể từ lần nộp đầu khi có
//! mục đích / bên mới; 10 ngày khi đổi thông tin bên cung cấp dịch vụ bảo vệ dữ liệu…) và lần nhắc của nó; index để job
//! nhắc quét mọi khách theo `remind_at`.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0015_dossier_updates"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("privacy_dossier")
                .add_column(schema::timestamp_with_time_zone_null("update_due_at")),
        );
        plan.alter_table(
            Alter::table("privacy_dossier")
                .add_column(schema::string_len_null("update_reason", 50)),
        );
        plan.alter_table(
            Alter::table("privacy_dossier")
                .add_column(schema::timestamp_with_time_zone_null("remind_at")),
        );
        plan.create_index(
            Index::new("privacy_dossier_remind_sweep_idx")
                .on("privacy_dossier", ["remind_at", "id"]),
        );
        // Bản đã nộp còn hiệu lực của mỗi khách, theo loại: tìm khi có thay đổi phải cập nhật.
        plan.create_index(
            Index::new("privacy_dossier_live_idx")
                .on("privacy_dossier", ["tenant_id", "status", "superseded_by", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("privacy_dossier_live_idx", "privacy_dossier");
        plan.drop_index("privacy_dossier_remind_sweep_idx", "privacy_dossier");
        plan.alter_table(Alter::table("privacy_dossier").drop_column("remind_at"));
        plan.alter_table(Alter::table("privacy_dossier").drop_column("update_reason"));
        plan.alter_table(Alter::table("privacy_dossier").drop_column("update_due_at"));
    }
}
