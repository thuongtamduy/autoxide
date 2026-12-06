//! Số đếm đăng nhập sai chuyển sang bảng chung của kernel (`auth_throttle`). Số đếm
//! cũ không được chép: chúng sống tối đa một cửa sổ (mặc định 15 phút).

use autoxide_kernel::migration::Plan;
use autoxide_kernel::unstable::throttle::throttle_migration;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0018_move_login_throttle"
    }

    fn up(&self, plan: &mut Plan) {
        throttle_migration("m0018_move_login_throttle", "auth").up(plan);
        plan.drop_table("auth_login_throttle");
    }

    fn down(&self, plan: &mut Plan) {
        // Dựng lại bảng cũ đúng như m0004 rồi bỏ bảng mới.
        autoxide_kernel::migration::Migration::up(
            &super::m0004_create_login_throttle::Migration,
            plan,
        );
        throttle_migration("m0018_move_login_throttle", "auth").down(plan);
    }
}
