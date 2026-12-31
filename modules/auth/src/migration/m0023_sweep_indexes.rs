//! Indexes for the hourly clean-up (`auth.cleanup`) of old invitations and of the approvals made by token exchange.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

// Câu dọn quét mọi khách trong một lần, nên không lọc `tenant_id`: index theo khách không giúp được, thiếu index theo hạn thì mỗi
// giờ đọc cả bảng.
const INVITATIONS: &str = "auth_invitation_expires_sweep_idx";
// Chỉ grant con (đổi token): grant người dùng duyệt không bao giờ bị dọn, không cần nằm trong index.
const GRANTS: &str = "auth_oauth_grants_exchanged_sweep_idx";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0023_sweep_indexes"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(Index::new(INVITATIONS).on("auth_invitation", ["expires_at"]));
        plan.create_index(
            Index::new(GRANTS)
                .on("auth_oauth_grants", ["expires_at"])
                .filter("parent_grant_id IS NOT NULL"),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(GRANTS, "auth_oauth_grants");
        plan.drop_index(INVITATIONS, "auth_invitation");
    }
}
