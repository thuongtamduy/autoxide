//! Migration that creates the `kernel_tenant_moves` table.

use super::*;
use crate::migration::{Alter, Index, Plan, Table};

/// The `kernel_tenant_moves` table (control plane; only the control database holds data).
pub(crate) struct CreateTenantMoves;

impl crate::migration::Migration for CreateTenantMoves {
    fn name(&self) -> &'static str {
        "m0011_create_tenant_moves"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("kernel_tenant_moves")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("from_placement_id"))
                .column(schema::uuid("to_placement_id"))
                .column(schema::boolean("keep_source"))
                .column(schema::string_len("state", 16))
                .column(schema::text("tables"))
                .column(schema::text_null("error"))
                .column(schema::string_len_null("runner", 64))
                .column(schema::timestamp_with_time_zone_null("runner_until"))
                .column(schema::timestamp_with_time_zone("moving_since"))
                .column(schema::uuid_null("requested_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .column(schema::timestamp_with_time_zone_null("finished_at")),
        );
        plan.create_index(
            Index::new("kernel_tenant_moves_tenant_idx")
                .on("kernel_tenant_moves", ["tenant_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("kernel_tenant_moves");
    }
}

/// The `gave_up` column of `kernel_tenant_moves`: the background job ran out of retries (the move stays in its
/// state until someone starts it again or aborts it). Expand-only: a new column with a default, so a server
/// that does not know it keeps working.
pub(crate) struct AddTenantMoveGaveUp;

impl crate::migration::Migration for AddTenantMoveGaveUp {
    fn name(&self) -> &'static str {
        "m0046_tenant_move_gave_up"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("kernel_tenant_moves")
                .add_column(schema::boolean("gave_up").default(false)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("kernel_tenant_moves").drop_column("gave_up"));
    }
}
