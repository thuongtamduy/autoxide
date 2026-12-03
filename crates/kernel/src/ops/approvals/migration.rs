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

impl crate::migration::Migration for AddApprovalKind {
    fn name(&self) -> &'static str {
        "k0006_approval_kind"
    }

    fn up(&self, plan: &mut crate::migration::Plan) {
        plan.alter_table(
            crate::migration::Alter::table(TABLE).add_column(schema::string_len_null("kind", 64)),
        )
        .alter_table(
            crate::migration::Alter::table(TABLE)
                .add_column(schema::string_len_null("reference", 128)),
        );
    }

    fn down(&self, plan: &mut crate::migration::Plan) {
        plan.alter_table(crate::migration::Alter::table(TABLE).drop_column("reference"))
            .alter_table(crate::migration::Alter::table(TABLE).drop_column("kind"));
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

/// Migration that creates `kernel_dual_control_thresholds` (step 54 P7): per tenant, command and currency, the amount
/// from which a second person must approve, from a date on (tenant level, every data database).
pub(crate) struct CreateDualControlThresholds;

const THRESHOLDS: &str = "kernel_dual_control_thresholds";

impl crate::migration::Migration for CreateDualControlThresholds {
    fn name(&self) -> &'static str {
        "k0007_dual_control_thresholds"
    }

    fn up(&self, plan: &mut crate::migration::Plan) {
        plan.create_table(
            crate::migration::Table::new(THRESHOLDS)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("command", 128))
                .column(schema::string_len("currency", 3))
                .column(schema::big_integer("amount_minor"))
                .column(schema::timestamp_with_time_zone("effective_from"))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at")),
        )
        .create_index(
            crate::migration::Index::new("kernel_dual_control_thresholds_lookup_idx")
                .on(THRESHOLDS, ["tenant_id", "command", "currency", "effective_from"]),
        );
    }

    fn down(&self, plan: &mut crate::migration::Plan) {
        plan.drop_table(THRESHOLDS);
    }
}
