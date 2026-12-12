//! Index for the search over every level: filter by country, order by `(code, id)` — like the lists of
//! provinces and communes, so a keyset page needs no sort.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0002_unit_code_page_index"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(
            Index::new("address_unit_code_page_idx").on("address_unit", ["country", "code", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("address_unit_code_page_idx", "address_unit");
    }
}
