//! Bảng `ledger_withholding_years`: doanh thu năm của người bán đã qua khấu trừ thay trên sổ của sàn, để biết lần khấu
//! trừ nào còn được giảm TNCN (trần 10 tỷ / năm, NQ 43/2026/QH16). Chỉ thêm bảng mới: không phá bản đang chạy.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

const TABLE: &str = "ledger_withholding_years";
const UNIQUE: &str = "ledger_withholding_years_key_unique";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0016_withholding_years"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(TABLE)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("book_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("seller_org_id"))
                .column(schema::integer("year"))
                .column(schema::string_len("currency", 3))
                .column(schema::big_integer("revenue_minor"))
                .column(schema::big_integer("reduced_minor"))
                .column(schema::boolean("prior_unknown").default(false))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_index(
            Index::unique(UNIQUE)
                .on(TABLE, ["tenant_id", "book_id", "seller_org_id", "year", "currency"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(UNIQUE, TABLE);
        plan.drop_table(TABLE);
    }
}
