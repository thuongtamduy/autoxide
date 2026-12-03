//! Migrations of `kernel_approval_requests`.

use super::*;

/// Migration that adds `requester` (the agent's reach for the command's permissions, a `PrincipalSnapshot` as
/// JSON) to `kernel_approval_requests`.
pub(crate) struct AddApprovalRequester;

impl MigrationName for AddApprovalRequester {
    fn name(&self) -> &str {
        "k0005_approval_requester"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for AddApprovalRequester {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new(TABLE))
                    .add_column(schema::text_null("requester"))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter().table(Alias::new(TABLE)).drop_column("requester").to_owned(),
            )
            .await
    }
}

/// Migration that adds `kind` and `reference` (requests a module raises, step 54) to `kernel_approval_requests`. SQLite
/// takes one column per `ALTER TABLE`.
pub(crate) struct AddApprovalKind;

impl MigrationName for AddApprovalKind {
    fn name(&self) -> &str {
        "k0006_approval_kind"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for AddApprovalKind {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new(TABLE))
                    .add_column(schema::string_len_null("kind", 64))
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new(TABLE))
                    .add_column(schema::string_len_null("reference", 128))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter().table(Alias::new(TABLE)).drop_column("reference").to_owned(),
            )
            .await?;
        manager
            .alter_table(Table::alter().table(Alias::new(TABLE)).drop_column("kind").to_owned())
            .await
    }
}

/// Migration that creates the table `kernel_approval_requests` (tenant level, every data database).
pub(crate) struct CreateApprovalRequests;

impl MigrationName for CreateApprovalRequests {
    fn name(&self) -> &str {
        "m0024_create_approval_requests"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for CreateApprovalRequests {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(Alias::new(TABLE))
                    .col(schema::pk_uuid("id"))
                    .col(schema::uuid("tenant_id"))
                    .col(schema::uuid("requested_by"))
                    .col(schema::uuid_null("api_key_id"))
                    .col(schema::string_len("summary", 600))
                    .col(schema::string_len("body_hash", 64))
                    .col(schema::text("permissions"))
                    .col(schema::string_len("status", 16))
                    .col(schema::uuid_null("decided_by"))
                    .col(schema::timestamp_with_time_zone_null("decided_at"))
                    .col(schema::string_len_null("reason", 2000))
                    .col(schema::timestamp_with_time_zone("expires_at"))
                    .col(schema::timestamp_with_time_zone("created_at"))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("kernel_approval_requests_list_idx")
                    .table(Alias::new(TABLE))
                    .col(Alias::new("tenant_id"))
                    .col(Alias::new("id"))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table(Alias::new(TABLE)).to_owned()).await
    }
}
