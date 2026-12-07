//! Index cho job tự đóng phiếu: lọc `status = solved`, đi theo lô bằng con trỏ `id` (`ORDER BY id`). Không có index
//! `(tenant_id, status, id)` thì mỗi lô phải lấy và sắp lại mọi phiếu `solved` của khách.

use autoxide_kernel::migration::Plan;

use super::m0001_create_support::index;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0014_solved_index"
    }

    fn up(&self, plan: &mut Plan) {
        index(
            plan,
            "support_tickets",
            "support_tickets_status_idx",
            &["tenant_id", "status", "id"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("support_tickets_status_idx", "support_tickets");
    }
}
