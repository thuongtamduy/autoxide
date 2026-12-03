//! Bảng `inventory_line_releases`.

use autoxide_kernel::migration::Plan;
use autoxide_kernel::migration::prelude::*;

use crate::migration::{drop_all, index, table};

pub(crate) struct CreateLineReleases;

impl autoxide_kernel::migration::Migration for CreateLineReleases {
    fn name(&self) -> &'static str {
        "m0016_create_line_releases"
    }

    fn up(&self, plan: &mut Plan) {
        let mut releases = table("inventory_line_releases");
        releases = releases
            .column(schema::uuid("reservation_id"))
            .column(schema::string_len("reference", 200))
            .column(schema::text("lines"))
            .column(schema::timestamp_with_time_zone("created_at"));
        plan.create_table(releases);
        index(
            plan,
            "inventory_line_releases",
            "inventory_line_releases_reference",
            &["tenant_id", "reference"],
            true,
        );
        index(
            plan,
            "inventory_line_releases",
            "inventory_line_releases_reservation_idx",
            &["tenant_id", "reservation_id"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        drop_all(plan, &["inventory_line_releases"]);
    }
}
