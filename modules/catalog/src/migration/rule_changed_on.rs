//! m0022: cột `changed_on` của `catalog_restriction_rules` — ngày (Việt Nam) lần nạp gói gần nhất thêm dòng hay đổi
//! điều ảnh hưởng `readiness` (mức, giấy tờ cần, ngày hết hiệu lực). Job hằng ngày của mọi database đọc cột này để
//! tính lại danh mục gắn mã vừa đổi, kể cả khi lượt xếp job lúc nạp gói lỡ (lỗi giữa chừng, placement mà tiến trình
//! nạp không phục vụ, bản sao đọc trễ). Dòng có sẵn: `NULL`. Chỉ thêm cột nullable: không phá bản đang chạy.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(super) struct AddRuleChangedOn;

impl autoxide_kernel::migration::Migration for AddRuleChangedOn {
    fn name(&self) -> &'static str {
        "m0022_rule_changed_on"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("catalog_restriction_rules").add_column(schema::date_null("changed_on")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("catalog_restriction_rules").drop_column("changed_on"));
    }
}
