//! The tree of tenants: a tenant below another one becomes a tenant like any other, with its data, its accounts and their
//! roles as they were. What the tenant above could do in it is gone (the rights were given in module `auth`).

use super::super::FillTenantPaths;
use crate::migration::{Alter, Index, Plan, schema};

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
    plan.alter_table(Alter::table("kernel_tenants").add_column(schema::uuid_null("parent_id")));
    plan.alter_table(Alter::table("kernel_tenants").add_column(schema::text("path").default("")));
    plan.data(FillTenantPaths);
    plan.create_index(Index::new("kernel_tenants_parent_idx").on("kernel_tenants", ["parent_id"]));
    plan.create_index(Index::new("kernel_tenants_path_idx").on("kernel_tenants", ["path", "id"]));
}
