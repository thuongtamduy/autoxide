//! Bỏ index `audit_entry_occurred_idx` (`tenant_id`, `occurred_at`, `id`): lọc `from` / `to` giờ đi theo khoảng `id`
//! (UUIDv7 sinh lúc event xảy ra) trên index `(tenant_id, id)` — cùng index sắp trang, nên trang `limit=50` của một khoảng
//! rộng đọc đúng 51 dòng thay vì sắp lại cả khoảng. Index cũ không còn câu nào dùng; giữ lại thì planner có thể chọn nó
//! rồi sắp, và mỗi lần ghi tốn thêm một index.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0003_drop_occurred_index"
    }

    fn up(&self, plan: &mut Plan) {
        plan.drop_index("audit_entry_occurred_idx", "audit_entry");
    }

    fn down(&self, plan: &mut Plan) {
        plan.create_index(
            Index::new("audit_entry_occurred_idx")
                .on("audit_entry", ["tenant_id", "occurred_at", "id"]),
        );
    }
}
