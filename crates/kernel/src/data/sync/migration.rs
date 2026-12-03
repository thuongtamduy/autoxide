//! Migration that creates a module's change-feed table `<module>_changes`.

use crate::migration::prelude::*;
use crate::migration::schema;
use crate::migration::{Index, Plan, Table};

/// Migration that creates the `<module>_changes` table (step 69 P2). A module that declares
/// `sync_resources` adds it to the END of its migration list:
///
/// ```ignore
/// autoxide_kernel::unstable::sync::changes_migration("m0007_create_changes", "notes"),
/// ```
pub fn changes_migration(name: &'static str, module: &'static str) -> Box<dyn MigrationTrait> {
    Box::new(ChangesMigration { name, module })
}

struct ChangesMigration {
    name: &'static str,
    module: &'static str,
}

impl crate::migration::Migration for ChangesMigration {
    fn name(&self) -> &'static str {
        self.name
    }

    fn up(&self, plan: &mut Plan) {
        let table = super::table_name(self.module);
        plan.create_table(
            Table::new(&table)
                // UUIDv7 sinh trong ứng dụng: cũng là con trỏ của client.
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("resource", 64))
                .column(schema::uuid("record_id"))
                // Nút và người sở hữu lúc đổi: lọc phạm vi như danh sách thường.
                .column(schema::uuid_null("org_id"))
                .column(schema::uuid_null("owner_id"))
                .column(schema::boolean("deleted"))
                .column(schema::timestamp_with_time_zone("changed_at")),
        );
        for (suffix, columns) in [
            // Đọc luồng: khách, loại, sau con trỏ.
            ("feed_idx", vec!["tenant_id", "resource", "id"]),
            // Worker xoá dòng quá hạn (mọi khách).
            ("changed_sweep_idx", vec!["changed_at"]),
        ] {
            plan.create_index((Index::new(format!("{table}_{suffix}"))).on(&table, columns));
        }
    }

    fn down(&self, plan: &mut Plan) {
        let table = super::table_name(self.module);
        plan.drop_table(&table);
    }
}
