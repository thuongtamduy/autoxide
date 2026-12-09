//! Migration that creates a module's change-feed table `<module>_changes`.

use crate::migration::schema;
use crate::migration::{Index, Plan, Table};

/// Adds the steps that create the `<module>_changes` table (step 69 P2) to `plan`. A module that declares
/// `sync_resources` calls it in the `up` of its migration, and [`drop_table`] in its `down`.
pub fn create_table(plan: &mut Plan, module: &str) {
    let table = super::table_name(module);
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

/// Adds the step that drops the `<module>_changes` table to `plan`.
pub fn drop_table(plan: &mut Plan, module: &str) {
    plan.drop_table(super::table_name(module));
}
