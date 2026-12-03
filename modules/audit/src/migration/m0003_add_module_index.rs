//! Index `audit_entry(module, id)`: lọc nhật ký theo module (`?module=…`) đi theo index thay vì
//! duyệt cả bảng — bảng chỉ lớn thêm, không bao giờ dọn.

use autoxide_kernel::migration::{Index, Plan};

pub(crate) struct Migration;

const INDEX: &str = "audit_entry_module_idx";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0003_add_module_index"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(Index::new(INDEX).on("audit_entry", ["module", "id"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(INDEX, "audit_entry");
    }
}
