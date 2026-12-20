//! Index `audit_forgotten_key_idx` (`tenant_id`, `key_id`, `subject`): lượt bàn giao khi xoay khoá chuỗi
//! (`forgotten::hand_over_step`) đọc bằng chứng của khách theo khoá chờ bàn giao, sắp theo `subject` (keyset), và kiểm
//! "còn bằng chứng chờ bàn giao không" (`forgotten::handover_pending`). Không có index này thì mỗi lô đọc hết bằng chứng
//! của khách (khoá chính `(tenant_id, subject)` không lọc được theo khoá).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0007_forgotten_key_index"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(
            Index::new("audit_forgotten_key_idx")
                .on("audit_forgotten", ["tenant_id", "key_id", "subject"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("audit_forgotten_key_idx", "audit_forgotten");
    }
}
