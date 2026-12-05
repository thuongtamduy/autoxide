//! Migration of the table `kernel_shares` (tenant level, in every data database).

/// Table `kernel_shares` (tenant level, every data database).
pub(crate) struct CreateShares;

impl crate::migration::Migration for CreateShares {
    fn name(&self) -> &'static str {
        "k0006_create_shares"
    }

    fn up(&self, plan: &mut crate::migration::Plan) {
        use crate::migration::{Index, Table, schema};
        plan.create_table(
            Table::new(super::TABLE)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("object_kind", 100))
                .column(schema::uuid("object_id"))
                .column(schema::string_len("subject_kind", 16))
                .column(schema::uuid("subject_id"))
                .column(schema::string_len("relation", 50))
                .column(schema::timestamp_with_time_zone_null("expires_at"))
                .column(schema::uuid("granted_by"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        plan.create_index(Index::unique("kernel_shares_unique").on(
            super::TABLE,
            ["tenant_id", "object_kind", "object_id", "subject_kind", "subject_id", "relation"],
        ));
        plan.create_index(Index::new("kernel_shares_subject_idx").on(
            super::TABLE,
            ["tenant_id", "subject_kind", "subject_id", "object_kind", "object_id"],
        ));
        plan.create_index(
            Index::new("kernel_shares_page_idx")
                .on(super::TABLE, ["tenant_id", "object_kind", "object_id", "id"]),
        );
    }

    fn down(&self, plan: &mut crate::migration::Plan) {
        plan.drop_table(super::TABLE);
    }
}
