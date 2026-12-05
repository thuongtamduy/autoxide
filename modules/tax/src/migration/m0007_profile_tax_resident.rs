//! Cột `tax_resident` của `tax_profiles` (cư trú thuế, mặc định `true`): mức giảm khấu trừ thay chỉ cho người cư trú
//! (giảm 30% TNCN theo NQ 43/2026/QH16). Chỉ thêm cột có mặc định: không phá bản đang chạy; hồ sơ cũ coi là cư trú —
//! đúng với gói `vn` hiện có (tỉ lệ khấu trừ của người không cư trú chưa có trong gói).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

const TABLE: &str = "tax_profiles";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0007_profile_tax_resident"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table(TABLE).add_column(schema::boolean("tax_resident").default(true)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(TABLE).drop_column("tax_resident"));
    }
}
