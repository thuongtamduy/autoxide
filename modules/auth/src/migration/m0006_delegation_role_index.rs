//! Index for finding the live delegations of a set of roles (every request that enters a child tenant by delegation,
//! and `GET /me/tenants`).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

// `DelegationService::usable`: `role_id IN (role của người dùng ở nút gốc)`, chưa thu hồi, sắp theo `id` (có thể
// thêm khách con: lọc trên các dòng đó). `id` cuối index: với một role, SQLite (không thống kê) đi thẳng theo thứ tự
// thay vì chọn khoá chính để khỏi sắp. Hạn (`expires_at`) so với giờ hiện tại nên không nằm trong điều kiện của
// index (Postgres chỉ nhận biểu thức bất biến); số uỷ quyền chưa thu hồi của một role nhỏ, lọc hạn trên chúng là đủ.
const NAME: &str = "auth_delegation_role_live_idx";
const TABLE: &str = "auth_delegation";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0006_delegation_role_index"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(
            Index::new(NAME)
                .on(TABLE, ["tenant_id", "role_id", "id"])
                .filter(r#""revoked_at" IS NULL"#),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(NAME, TABLE);
    }
}
