//! Migration that creates `kernel_custom_fields`.

use super::*;
use crate::migration::{Index, Plan, Table};

/// Migration that creates `kernel_custom_fields` (tenant level, every data database).
pub(crate) struct CreateCustomFields;

impl crate::migration::Migration for CreateCustomFields {
    fn name(&self) -> &'static str {
        "m0029_create_custom_fields"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(TABLE)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("target", 128))
                .column(schema::string_len("key", 64))
                .column(schema::string_len("data_type", 16))
                .column(schema::text("labels"))
                .column(schema::text("help"))
                .column(schema::boolean("required"))
                .column(schema::text("options"))
                .column(schema::integer_null("scale"))
                .column(schema::string_len_null("min_value", 64))
                .column(schema::string_len_null("max_value", 64))
                .column(schema::string_len_null("reference_kind", 128))
                .column(schema::text_null("default_value"))
                .column(schema::string_len("visibility", 16))
                .column(schema::boolean("filterable"))
                .column(schema::boolean("personal_data"))
                .column(schema::integer("position"))
                .column(schema::boolean("active"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_index(
            Index::unique("kernel_custom_fields_key").on(TABLE, ["tenant_id", "target", "key"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(TABLE);
    }
}
