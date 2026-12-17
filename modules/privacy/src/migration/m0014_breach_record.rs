//! Sổ sự cố: biên bản xác nhận vi phạm do bên kiểm soát lập (Luật 91/2025/QH15 Điều 23 khoản 2) — số / ký hiệu và lúc
//! lập; và index để job xoá hồ sơ sự cố đã đóng quá hạn lưu (Nghị định 356/2025/NĐ-CP Điều 29 khoản 1 điểm c) quét mọi
//! khách theo lúc đóng.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0014_breach_record"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("privacy_breach")
                .add_column(schema::string_len_null("confirmation_reference", 200)),
        );
        plan.alter_table(
            Alter::table("privacy_breach")
                .add_column(schema::timestamp_with_time_zone_null("confirmed_at")),
        );
        plan.create_index(
            Index::new("privacy_breach_closed_sweep_idx").on("privacy_breach", ["closed_at", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("privacy_breach_closed_sweep_idx", "privacy_breach");
        plan.alter_table(Alter::table("privacy_breach").drop_column("confirmed_at"));
        plan.alter_table(Alter::table("privacy_breach").drop_column("confirmation_reference"));
    }
}
