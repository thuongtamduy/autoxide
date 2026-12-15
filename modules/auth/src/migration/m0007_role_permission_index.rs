//! Index for finding the roles that grant or ban one permission (who holds a permission at a unit).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

// `PermissionHolders`: mọi câu con "role cấp / cấm permission X" lọc `permission = X` (rồi `effect`, `scope`); index
// cũ `(tenant_id, role_id, permission)` không dùng được khi không biết role. `role_id` cuối: câu con chỉ chọn cột này,
// đọc thẳng từ index.
const NAME: &str = "auth_role_permission_permission_idx";
const TABLE: &str = "auth_role_permission";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0007_role_permission_index"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(Index::new(NAME).on(TABLE, ["tenant_id", "permission", "role_id"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(NAME, TABLE);
    }
}
