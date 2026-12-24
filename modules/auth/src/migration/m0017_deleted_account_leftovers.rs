//! Removes rows kept about accounts deleted before account deletion covered them: emergency marks, role activations
//! (with the reasons people typed) and revoked OAuth approvals.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0017_deleted_account_leftovers"
    }

    // Ba bảng không có foreign key tới `auth_user`; từ nay lệnh xoá tài khoản dọn chúng. Tài khoản và các dòng này luôn cùng
    // khách, nên cùng database: không thấy tài khoản nghĩa là nó đã bị xoá.
    fn up(&self, plan: &mut Plan) {
        for table in ["auth_emergency_accounts", "auth_role_activations", "auth_oauth_grants"] {
            plan.sql(format!(
                "DELETE FROM {table} WHERE NOT EXISTS (SELECT 1 FROM auth_user \
                 WHERE auth_user.id = {table}.user_id AND auth_user.tenant_id = {table}.tenant_id)"
            ));
        }
    }

    // Dữ liệu của tài khoản đã xoá không khôi phục.
    fn down(&self, _plan: &mut Plan) {}
}
