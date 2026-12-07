//! Migration of the tag tables (`kernel_tags`, `kernel_record_tags`).

use super::{RECORD_TAGS, TAGS};
use crate::migration::schema;
use crate::migration::{Index, Plan, Table};

/// Migration that creates `kernel_tags` and `kernel_record_tags` (tenant level, every data database).
pub(crate) struct CreateTags;

impl crate::migration::Migration for CreateTags {
    fn name(&self) -> &'static str {
        "m0027_create_tags"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(TAGS)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("name", 200))
                .column(schema::string_len("normalized", 200))
                .column(schema::string_len("color", 16))
                .column(schema::string_len_null("description", 500))
                .column(schema::uuid("created_by"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        plan.create_index(
            Index::unique("kernel_tags_normalized").on(TAGS, ["tenant_id", "normalized"]),
        );
        plan.create_table(
            Table::new(RECORD_TAGS)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("kind", 128))
                .column(schema::string_len("record_id", 200))
                .column(schema::uuid_null("record_uuid"))
                .column(schema::uuid("tag_id"))
                .column(schema::uuid("created_by"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        for (name, columns, unique) in [
            ("kernel_record_tags_record", vec!["tenant_id", "kind", "record_id", "tag_id"], true),
            (
                "kernel_record_tags_tag_idx",
                vec!["tenant_id", "tag_id", "kind", "record_uuid"],
                false,
            ),
        ] {
            plan.create_index(
                (if unique { Index::unique(name) } else { Index::new(name) })
                    .on(RECORD_TAGS, columns),
            );
        }
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(RECORD_TAGS);
        plan.drop_table(TAGS);
    }
}
