//! Quyền theo nút của cây tổ chức (bước 34 mục 2):
//!
//! - `auth_role_permission.scope`: độ sâu của permission trong role (`own` / `unit` / `subtree` /
//!   `tenant`); dòng cũ là `tenant` — mọi người giữ đúng quyền cũ.
//! - `auth_user_role.org_id`: membership = (người, nút, role). Dòng cũ gắn ở nút gốc (= ID của
//!   khách). Khoá unique thêm `org_id`: một người có cùng role ở hai nút.
//! - `auth_api_key.org_id`: hàng rào của API key (nút gốc = không rào); key cũ gắn ở gốc.
//!
//! Hai cột `org_id` là NULL được ở database, điền ngay trong migration và service luôn ghi: thêm
//! cột NOT NULL không `DEFAULT` cho bảng có dữ liệu cần dựng lại bảng, không đáng cho một giá trị
//! mà ứng dụng luôn đặt.

use autoxide_kernel::db::{MigrationDb, Queries};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, DataStep, Index, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0029_org_scopes"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("auth_role_permission")
                .add_column(schema::string_len("scope", 16).default("tenant")),
        );
        for table in ["auth_user_role", "auth_api_key"] {
            plan.alter_table(Alter::table(table).add_column(schema::uuid_null("org_id")));
            plan.sql(format!("UPDATE {table} SET org_id = tenant_id"));
        }
        plan.drop_index("auth_user_role_unique", "auth_user_role");
        plan.create_index(
            Index::unique("auth_user_role_unique")
                .on("auth_user_role", ["tenant_id", "user_id", "org_id", "role_id"]),
        );
        plan.create_index(
            Index::new("auth_user_role_org_idx").on("auth_user_role", ["tenant_id", "org_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        // Membership ở nút khác gốc không có chỗ trong schema cũ: từ chối thay vì làm mất quyền.
        plan.data(RefuseBelowRoot);
        plan.drop_index("auth_user_role_org_idx", "auth_user_role");
        plan.drop_index("auth_user_role_unique", "auth_user_role");
        plan.create_index(
            Index::unique("auth_user_role_unique")
                .on("auth_user_role", ["tenant_id", "user_id", "role_id"]),
        );
        for table in ["auth_api_key", "auth_user_role"] {
            plan.alter_table(Alter::table(table).drop_column("org_id"));
        }
        plan.alter_table(Alter::table("auth_role_permission").drop_column("scope"));
    }
}

/// Dừng `down` (cả migration lùi lại) khi còn membership ở nút dưới gốc.
struct RefuseBelowRoot;

// `#[async_trait]`: `DataStep` được gọi qua `dyn` (Rust chưa hỗ trợ trực tiếp hàm `async` trong trait như vậy).
#[autoxide_kernel::async_trait]
impl DataStep for RefuseBelowRoot {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        // tenant-scope: kiểm trước khi lùi migration, đếm trên mọi khách.
        let below_root = db
            .sql("SELECT COUNT(*) FROM auth_user_role WHERE org_id <> tenant_id")
            .all::<(i64,)>()
            .await?
            .first()
            .map_or(0, |(count,)| *count);
        if below_root > 0 {
            return Err(Error::internal(format!(
                "{below_root} memberships are below the root unit; remove them before reverting \
                 m0029_org_scopes"
            )));
        }
        Ok(())
    }
}
