//! Bảng `inventory_line_releases`.

use autoxide_kernel::migration::prelude::*;

use crate::migration::{drop_all, index, table};

pub(crate) struct CreateLineReleases;

impl MigrationName for CreateLineReleases {
    fn name(&self) -> &str {
        "m0016_create_line_releases"
    }
}

#[autoxide_kernel::async_trait]
impl MigrationTrait for CreateLineReleases {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let mut releases = table("inventory_line_releases");
        releases
            .col(schema::uuid("reservation_id"))
            .col(schema::string_len("reference", 200))
            .col(schema::text("lines"))
            .col(schema::timestamp_with_time_zone("created_at"));
        manager.create_table(releases).await?;
        index(
            manager,
            "inventory_line_releases",
            "inventory_line_releases_reference",
            &["tenant_id", "reference"],
            true,
        )
        .await?;
        index(
            manager,
            "inventory_line_releases",
            "inventory_line_releases_reservation_idx",
            &["tenant_id", "reservation_id"],
            false,
        )
        .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        drop_all(manager, &["inventory_line_releases"]).await
    }
}
