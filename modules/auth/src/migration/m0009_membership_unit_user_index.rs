//! Index for listing the members of a unit (who has a membership at a unit).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

// `PermissionHolders::members`: câu con "user_id của membership ở nút X (hay trong nhánh X)" lọc `org_id`; index cũ
// `(tenant_id, org_id, id)` phải đọc lại dòng để lấy `user_id`. `user_id` cuối: câu con chỉ chọn cột này, đọc thẳng từ
// index.
const NAME: &str = "auth_user_role_org_user_idx";
const TABLE: &str = "auth_user_role";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0009_membership_unit_user_index"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(Index::new(NAME).on(TABLE, ["tenant_id", "org_id", "user_id"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(NAME, TABLE);
    }
}
