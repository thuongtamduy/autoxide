//! The tree of tenants: a tenant below another one becomes a tenant like any other, with its data, its accounts and their
//! roles as they were. What the tenant above could do in it is gone (the rights were given in module `auth`).

use super::super::FillTenantPaths;
use crate::db::{MigrationDb, SqlQueries as _};
use crate::error::Error;
use crate::migration::{Alter, DataStep, Index, Plan, schema};

pub(super) fn up(plan: &mut Plan) {
    plan.data(EndDelegatedApprovals);
    // Index trước cột: SQLite không bỏ được cột còn nằm trong index.
    plan.drop_index("kernel_tenants_path_idx", "kernel_tenants");
    plan.drop_index("kernel_tenants_parent_idx", "kernel_tenants");
    for column in ["path", "parent_id"] {
        plan.alter_table(Alter::table("kernel_tenants").drop_column(column));
    }
}

/// Every tenant comes back at the top: which one was below which is not kept.
pub(super) fn down(plan: &mut Plan) {
    plan.alter_table(Alter::table("kernel_tenants").add_column(schema::uuid_null("parent_id")));
    plan.alter_table(Alter::table("kernel_tenants").add_column(schema::text("path").default("")));
    plan.data(FillTenantPaths);
    plan.create_index(Index::new("kernel_tenants_parent_idx").on("kernel_tenants", ["parent_id"]));
    plan.create_index(Index::new("kernel_tenants_path_idx").on("kernel_tenants", ["path", "id"]));
}

/// Approvals of an agent's command given by someone of the tenant above, not used yet: that person has no rights here any
/// more, so the agent asks again and someone of the tenant decides.
struct EndDelegatedApprovals;

// `#[async_trait]`: `DataStep` được gọi qua `dyn` (Rust chưa hỗ trợ trực tiếp hàm `async` trong trait như vậy).
#[async_trait::async_trait]
impl DataStep for EndDelegatedApprovals {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        // tenant-scope: nâng cấp dữ liệu, trên mọi khách. `decider` là JSON do serde ghi (`PrincipalSnapshot`), không có
        // khoảng trắng.
        db.sql(
            "UPDATE kernel_approval_requests SET status = 'expired' \
             WHERE status = 'approved' AND kind IS NULL AND decider LIKE :delegated",
        )
        .bind("delegated", "%\"access\":{\"kind\":\"delegation\"%".to_owned())
        .execute()
        .await?;
        Ok(())
    }
}
