//! `m0027_case_takedown`: luồng thông báo – phản đối quyền tác giả trên dịch vụ lưu trữ nội dung (NĐ 17/2023/NĐ-CP
//! Điều 114, sửa bởi NĐ 134/2026/NĐ-CP): hạn tạm gỡ, hạn phản đối, lúc phản đối của vụ việc. Cột cho phép NULL nên
//! vụ cũ không cần điền.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(super) struct CaseTakedown;

const TABLE: &str = "compliance_cases";
const COLUMNS: [&str; 3] = ["restrict_due_at", "objection_due_at", "objected_at"];

impl autoxide_kernel::migration::Migration for CaseTakedown {
    fn name(&self) -> &'static str {
        "m0027_case_takedown"
    }

    fn up(&self, plan: &mut Plan) {
        for column in COLUMNS {
            plan.alter_table(
                Alter::table(TABLE).add_column(schema::timestamp_with_time_zone_null(column)),
            );
        }
        // Job hằng giờ quét mọi khách của database tìm vụ quá hạn phản đối: lọc theo hạn trước.
        super::index(
            plan,
            TABLE,
            "compliance_cases_objection_due_sweep_idx",
            &["objection_due_at", "id"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("compliance_cases_objection_due_sweep_idx", TABLE);
        for column in COLUMNS.iter().rev() {
            plan.alter_table(Alter::table(TABLE).drop_column(*column));
        }
    }
}
