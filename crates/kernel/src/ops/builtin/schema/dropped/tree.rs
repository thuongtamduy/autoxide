//! The tree of tenants: a tenant below another one becomes a tenant like any other, with its data, its accounts and their
//! roles as they were. What the tenant above could do in it is gone (the rights were given in module `auth`).

use std::collections::HashSet;

use uuid::Uuid;

use super::super::FillTenantPaths;
use crate::db::{MigrationDb, SqlQueries as _};
use crate::error::Error;
use crate::migration::{Alter, DataStep, Index, Plan, schema};
use crate::time::Timestamp;

/// Keeps which tenants people of another one could work in (`child_until`), before the tree and the merges are gone.
pub(super) fn remember(plan: &mut Plan) {
    plan.alter_table(
        Alter::table("kernel_tenants")
            .add_column(schema::timestamp_with_time_zone_null("child_until")),
    );
    plan.data(RememberChildren);
}

pub(super) fn up(plan: &mut Plan) {
    // Index trước cột: SQLite không bỏ được cột còn nằm trong index.
    plan.drop_index("kernel_tenants_path_idx", "kernel_tenants");
    plan.drop_index("kernel_tenants_parent_idx", "kernel_tenants");
    for column in ["path", "parent_id"] {
        plan.alter_table(Alter::table("kernel_tenants").drop_column(column));
    }
}

/// Every tenant comes back at the top: which one was below which is not kept.
pub(super) fn down(plan: &mut Plan) {
    plan.alter_table(Alter::table("kernel_tenants").drop_column("child_until"));
    plan.alter_table(Alter::table("kernel_tenants").add_column(schema::uuid_null("parent_id")));
    plan.alter_table(Alter::table("kernel_tenants").add_column(schema::text("path").default("")));
    plan.data(FillTenantPaths);
    plan.create_index(Index::new("kernel_tenants_parent_idx").on("kernel_tenants", ["parent_id"]));
    plan.create_index(Index::new("kernel_tenants_path_idx").on("kernel_tenants", ["path", "id"]));
}

/// A tenant below another one, and every tenant such a tenant was merged into: a merge took its configuration along
/// (webhooks…), with whoever set it up.
struct RememberChildren;

#[async_trait::async_trait]
impl DataStep for RememberChildren {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let below = db.sql("SELECT id FROM kernel_tenants WHERE parent_id IS NOT NULL");
        let below = below.all::<(Uuid,)>().await?;
        let mut children: HashSet<Uuid> = below.into_iter().map(|(id,)| id).collect();
        let merges = "SELECT source_tenant_id, target_tenant_id FROM kernel_relocations \
                      WHERE kind = 'merge' AND state = 'done'";
        let merges = db.sql(merges).all::<(Uuid, Uuid)>().await?;
        // Gộp nối tiếp (a vào b, b vào c): lặp tới khi không thêm được khách nào; mỗi vòng thêm ít nhất một nên luôn dừng.
        loop {
            let before = children.len();
            for (source, target) in &merges {
                if children.contains(source) {
                    children.insert(*target);
                }
            }
            if children.len() == before {
                break;
            }
        }
        let now = Timestamp::now();
        for id in children {
            let update = db.sql("UPDATE kernel_tenants SET child_until = :now WHERE id = :id");
            update.bind("now", now).bind("id", id).execute().await?;
        }
        Ok(())
    }
}
