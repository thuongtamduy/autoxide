//! `plans_signup` và `plans_provisioning`: cột khách vừa tạo đổi tên `tenant_id` → `created_tenant_id`. Hai bảng là
//! hàng đợi của mặt điều khiển, không thuộc khách nào: khách chỉ có sau khi cấp phát xong, nên cột cho phép null. Tên
//! `tenant_id` ở lớp `db` của kernel nghĩa là "dòng thuộc khách này" (không null, mọi câu lọc theo nó); bảng
//! control-plane có cột khách cho phép null đặt tên khác. Không có index nào trên cột này. Trước 1.0: đổi tên thẳng
//! (SQLite từ 3.25 và Postgres đều có `RENAME COLUMN`); `down` đổi lại.

use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

const TABLES: [&str; 2] = ["plans_signup", "plans_provisioning"];

fn rename(plan: &mut Plan, from: &str, to: &str) {
    for table in TABLES {
        plan.alter_table(Alter::table(table).rename_column(from, to));
    }
}

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0018_created_tenant"
    }

    fn up(&self, plan: &mut Plan) {
        rename(plan, "tenant_id", "created_tenant_id");
    }

    fn down(&self, plan: &mut Plan) {
        rename(plan, "created_tenant_id", "tenant_id");
    }
}
