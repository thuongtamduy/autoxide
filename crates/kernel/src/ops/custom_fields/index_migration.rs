//! Migration that creates the custom field filter index table of a module (split out of `custom_fields.rs`
//! so the file does not grow longer).

use crate::migration::prelude::MigrationTrait;
use crate::migration::{Index, Migration, Plan, Table, schema};

/// Migration that creates the filter index table `<module>_custom_index` of module `module` (like `outbox_migration`).
pub fn index_migration(name: &'static str, module: &'static str) -> Box<dyn MigrationTrait> {
    Box::new(IndexMigration { name, module })
}

struct IndexMigration {
    name: &'static str,
    module: &'static str,
}

impl Migration for IndexMigration {
    fn name(&self) -> &'static str {
        self.name
    }

    fn up(&self, plan: &mut Plan) {
        let table = format!("{}_custom_index", self.module);
        plan.create_table(
            Table::new(&table)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("record_id"))
                .column(schema::uuid("field_id"))
                .column(schema::string_len_null("value_text", 400))
                .column(schema::big_integer_null("value_int")),
        );
        for (suffix, column) in
            [("text", "value_text"), ("int", "value_int"), ("record", "record_id")]
        {
            let columns: &[&str] = if column == "record_id" {
                &["tenant_id", column]
            } else {
                &["tenant_id", "field_id", column]
            };
            plan.create_index(Index::new(format!("{table}_{suffix}_idx")).on(&table, columns));
        }
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(format!("{}_custom_index", self.module));
    }
}
