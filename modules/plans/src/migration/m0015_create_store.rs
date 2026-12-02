//! Bảng của phần mua trong ứng dụng qua App Store / Google Play (bước 69 P4).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        "m0015_create_store"
    }
}

async fn index(
    manager: &SchemaManager<'_>,
    table: &str,
    name: &str,
    columns: &[&str],
    unique: bool,
) -> Result<(), DbErr> {
    let mut index = Index::create();
    index.name(name).table(Alias::new(table));
    for column in columns {
        index.col(Alias::new(*column));
    }
    if unique {
        index.unique();
    }
    manager.create_index(index.to_owned()).await
}

#[autoxide_kernel::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table("plans_store_product")
                    .col(schema::pk_uuid("id"))
                    .col(schema::string_len("store", 16))
                    .col(schema::string_len("product_id", 200))
                    .col(schema::uuid("plan_id"))
                    .col(schema::timestamp_with_time_zone("created_at"))
                    .col(schema::timestamp_with_time_zone("updated_at"))
                    .to_owned(),
            )
            .await?;
        index(
            manager,
            "plans_store_product",
            "plans_store_product_unique",
            &["store", "product_id"],
            true,
        )
        .await?;
        manager
            .create_table(
                Table::create()
                    .table("plans_store_purchase")
                    .col(schema::pk_uuid("id"))
                    .col(schema::uuid("tenant_id"))
                    .col(schema::string_len("store", 16))
                    .col(schema::string_len("original_transaction_id", 200))
                    .col(schema::string_len("transaction_id", 200))
                    .col(schema::string_len("product_id", 200))
                    .col(schema::string_len("state", 16))
                    .col(schema::timestamp_with_time_zone_null("expires_at"))
                    .col(schema::boolean("sandbox"))
                    .col(schema::timestamp_with_time_zone("created_at"))
                    .col(schema::timestamp_with_time_zone("updated_at"))
                    .to_owned(),
            )
            .await?;
        index(
            manager,
            "plans_store_purchase",
            "plans_store_purchase_unique",
            &["store", "original_transaction_id"],
            true,
        )
        .await?;
        index(
            manager,
            "plans_store_purchase",
            "plans_store_purchase_tenant_idx",
            &["tenant_id", "state"],
            false,
        )
        .await?;
        manager
            .create_table(
                Table::create()
                    .table("plans_store_notification")
                    .col(schema::pk_uuid("id"))
                    .col(schema::string_len("store", 16))
                    .col(schema::string_len("notification_id", 200))
                    .col(schema::timestamp_with_time_zone("received_at"))
                    .to_owned(),
            )
            .await?;
        index(
            manager,
            "plans_store_notification",
            "plans_store_notification_unique",
            &["store", "notification_id"],
            true,
        )
        .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for table in crate::store::TABLES.iter().rev() {
            manager.drop_table(Table::drop().table(Alias::new(*table)).to_owned()).await?;
        }
        Ok(())
    }
}
