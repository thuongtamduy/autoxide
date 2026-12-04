//! Migrations of `kernel_approval_requests`.

use super::*;
use crate::migration::{Alter, Index, Plan, Table};

/// Migration that adds `requester` (the agent's reach for the command's permissions, a `PrincipalSnapshot` as
/// JSON) to `kernel_approval_requests`.
pub(crate) struct AddApprovalRequester;

impl crate::migration::Migration for AddApprovalRequester {
    fn name(&self) -> &'static str {
        "k0005_approval_requester"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(TABLE).add_column(schema::text_null("requester")));
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(TABLE).drop_column("requester"));
    }
}

/// Migration that adds `decider` (the reach of the person who decided a request a module raised, a `PrincipalSnapshot`
/// as JSON, as it was when they decided) to `kernel_approval_requests`, and an index to find a module's request by its
/// `reference` (a two-person run still waiting is answered again, not raised twice).
pub(crate) struct AddApprovalDecider;

impl crate::migration::Migration for AddApprovalDecider {
    fn name(&self) -> &'static str {
        "k0010_approval_decider"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(TABLE).add_column(schema::text_null("decider")))
            .create_index(
                Index::new("kernel_approval_requests_reference_idx")
                    .on(TABLE, ["tenant_id", "kind", "reference", "status"]),
            );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("kernel_approval_requests_reference_idx", TABLE)
            .alter_table(Alter::table(TABLE).drop_column("decider"));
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

impl crate::migration::Migration for CreateApprovalRequests {
    fn name(&self) -> &'static str {
        "m0024_create_approval_requests"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(TABLE)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("requested_by"))
                .column(schema::uuid_null("api_key_id"))
                .column(schema::string_len("summary", 600))
                .column(schema::string_len("body_hash", 64))
                .column(schema::text("permissions"))
                .column(schema::string_len("status", 16))
                .column(schema::uuid_null("decided_by"))
                .column(schema::timestamp_with_time_zone_null("decided_at"))
                .column(schema::string_len_null("reason", 2000))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        plan.create_index(
            Index::new("kernel_approval_requests_list_idx").on(TABLE, ["tenant_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(TABLE);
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
