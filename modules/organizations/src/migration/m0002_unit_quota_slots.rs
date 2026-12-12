//! Remember on each unit which limit hold counts it now (one for the general limit, one for its unit type), so that
//! requests running at the same time on one unit never give back each other's hold.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0002_unit_quota_slots"
    }

    // Mỗi cột một câu `ALTER`: SQLite chỉ nhận một thay đổi mỗi câu. Dòng có sẵn để `NULL`: nghĩa là chỗ giữ lúc tạo
    // nút (mã `organizations.unit:<id>`), đúng mã các bản trước đã dùng, nên không cần bước dữ liệu.
    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("organizations_unit").add_column(schema::uuid_null("quota_slot")),
        );
        plan.alter_table(
            Alter::table("organizations_unit").add_column(schema::uuid_null("type_slot")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("organizations_unit").drop_column("type_slot"));
        plan.alter_table(Alter::table("organizations_unit").drop_column("quota_slot"));
    }
}
