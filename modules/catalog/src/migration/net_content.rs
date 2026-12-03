//! m0012: lượng tịnh của biến thể (`net_quantity` + `net_unit`) và đơn giá theo đơn vị cơ sở trên
//! storefront. SQLite chỉ thêm được một cột mỗi lệnh `ALTER TABLE`: thêm từng cột.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(super) struct AddNetContent;

const COLUMNS: [(&str, &str); 4] = [
    ("catalog_variants", "net_quantity"),
    ("catalog_variants", "net_unit"),
    ("catalog_storefront_entries", "unit_price_minor"),
    ("catalog_storefront_entries", "unit_price_unit"),
];

impl autoxide_kernel::migration::Migration for AddNetContent {
    fn name(&self) -> &'static str {
        "m0012_net_content"
    }

    fn up(&self, plan: &mut Plan) {
        for (table, column) in COLUMNS {
            let definition = if column.ends_with("unit") {
                schema::string_len_null(column, 8)
            } else {
                schema::big_integer_null(column)
            };
            plan.alter_table(Alter::table(table).add_column(definition));
        }
    }

    fn down(&self, plan: &mut Plan) {
        for (table, column) in COLUMNS.iter().rev() {
            plan.alter_table(Alter::table(*table).drop_column(*column));
        }
    }
}
