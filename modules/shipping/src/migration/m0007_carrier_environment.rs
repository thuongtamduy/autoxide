//! Cột `sandbox` (bool) của `shipping_carrier_accounts` → cột `environment` (`production` |
//! `sandbox`), cùng quy ước với mọi bộ nối nhà cung cấp khác (`Environment` của kernel).
//! Dữ liệu cũ chuyển đúng: `sandbox = true` → `sandbox`, còn lại `production`.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const TABLE: &str = "shipping_carrier_accounts";

impl MigrationName for Migration {
    fn name(&self) -> &str {
        "m0007_carrier_environment"
    }
}

#[autoxide_kernel::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(TABLE)
                    .add_column(schema::string_len("environment", 16).default("production"))
                    .to_owned(),
            )
            .await?;
        let backfill = Query::update()
            .table(TABLE)
            .value("environment", "sandbox")
            .and_where(Expr::col("sandbox").eq(true))
            .to_owned();
        manager.exec_stmt(backfill).await?;
        // migration-safety: cột cũ đã chuyển hết sang `environment`; trước 1.0 không giữ bản chạy song song.
        manager.alter_table(Table::alter().table(TABLE).drop_column("sandbox").to_owned()).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(TABLE)
                    .add_column(schema::boolean("sandbox").default(false))
                    .to_owned(),
            )
            .await?;
        let restore = Query::update()
            .table(TABLE)
            .value("sandbox", true)
            .and_where(Expr::col("environment").eq("sandbox"))
            .to_owned();
        manager.exec_stmt(restore).await?;
        // migration-safety: đường lùi, cột `sandbox` đã được khôi phục ở trên.
        manager.alter_table(Table::alter().table(TABLE).drop_column("environment").to_owned()).await
    }
}
