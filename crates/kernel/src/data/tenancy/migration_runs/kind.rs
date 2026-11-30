// Loại lượt của `kernel_migration_runs` (D-20261126-upgrade-rollback): `placements` (migrate các placement — lệnh,
// API, lúc khởi động), `rollback`, `upgrade` (phần placement của `autoxide upgrade`); kèm phiên bản đi và đến của lượt nâng / lùi.

use crate::migration::prelude::{DbErr, MigrationName, MigrationTrait, SchemaManager, Table};
use crate::migration::schema;

/// Kind of a placement migration run.
pub(crate) const PLACEMENTS: &str = "placements";
/// Kind of a rollback run.
pub(crate) const ROLLBACK: &str = "rollback";
/// Kind of the placement part of `autoxide upgrade`.
pub(crate) const UPGRADE: &str = "upgrade";

pub(crate) struct AddMigrationRunKind;

/// `kernel_migration_runs.backup` (where `autoxide upgrade` backed up before migrating, so a rerun names it)
/// and `kernel_backups.pinned_until` (a scheduled backup an upgrade relies on is kept until then, whatever
/// `AUTOXIDE_BACKUP_KEEP` says) — step 71 G3, D-20261130-upgrade-rest.
pub(crate) struct AddUpgradeRecords;

impl MigrationName for AddUpgradeRecords {
    fn name(&self) -> &str {
        "m0045_upgrade_records"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for AddUpgradeRecords {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table("kernel_migration_runs")
                    .add_column(schema::string_len_null("backup", 1024))
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table("kernel_backups")
                    .add_column(schema::timestamp_with_time_zone_null("pinned_until"))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter().table("kernel_backups").drop_column("pinned_until").to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter().table("kernel_migration_runs").drop_column("backup").to_owned(),
            )
            .await
    }
}

impl MigrationName for AddMigrationRunKind {
    fn name(&self) -> &str {
        "m0043_migration_run_kind"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for AddMigrationRunKind {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // Mỗi cột một lệnh ALTER: SQLite chỉ nhận một cột mỗi lệnh.
        for column in [
            schema::string_len("kind", 16).default(PLACEMENTS).to_owned(),
            schema::string_len_null("from_version", 32),
            schema::string_len_null("to_version", 32),
        ] {
            let mut column = column;
            manager
                .alter_table(
                    Table::alter()
                        .table("kernel_migration_runs")
                        .add_column(&mut column)
                        .to_owned(),
                )
                .await?;
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for column in ["to_version", "from_version", "kind"] {
            manager
                .alter_table(
                    Table::alter().table("kernel_migration_runs").drop_column(column).to_owned(),
                )
                .await?;
        }
        Ok(())
    }
}
